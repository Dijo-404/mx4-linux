use std::{
    fs::File,
    io::{self, Write},
    os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
    path::PathBuf,
    ptr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use mx4_core::reporting::{self, Ownership, valid_identity};
use serde::Serialize;
use serde_json::{Map, Value as Json, json};

use crate::{
    errors::HidppError,
    features::{self, Capability, Descriptor, EasySwitch, Setting, Value},
    hidpp::Device,
    hidraw::{Hardware, poll_timeout},
    listener::{self, Event, Listener},
    protocol::{self, Lines},
    receiver::{self, Diagnostic},
};

pub struct Engine {
    hardware: Hardware,
    journals: PathBuf,
    output: Box<dyn Write>,
    abandoned: bool,
    input: Option<File>,
    lines: Lines,
    session: Option<Session>,
}

struct Session {
    id: i64,
    dev: Device,
    listener: Listener,
}

#[derive(Serialize)]
struct Entry {
    id: String,
    name: String,
    online: bool,
    path: PathBuf,
    number: u8,
    #[serde(flatten)]
    battery: BatteryReply,
    stable_id: Option<String>,
    identity_source: Option<String>,
    easy_switch: EasySwitch,
    settings: Vec<Descriptor>,
}

#[derive(Default, Serialize)]
struct BatteryReply {
    battery: Option<String>,
    battery_percent: Option<u8>,
    battery_observed_at: Option<f64>,
}

impl BatteryReply {
    fn read(dev: &mut Device) -> Result<Self, HidppError> {
        Ok(
            features::battery(dev)?.map_or_else(Self::default, |battery| Self {
                battery: Some(battery.text),
                battery_percent: battery.percent,
                battery_observed_at: battery.percent.and_then(|_| {
                    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
                    Some(now.as_secs_f64())
                }),
            }),
        )
    }
}

impl Engine {
    pub fn new(
        hardware: Hardware,
        journals: impl Into<PathBuf>,
        output: impl Write + 'static,
    ) -> Self {
        Self {
            hardware,
            journals: journals.into(),
            output: Box::new(output),
            abandoned: false,
            input: None,
            lines: Lines::default(),
            session: None,
        }
    }

    pub fn hardware(&self) -> &Hardware {
        &self.hardware
    }

    pub fn run(&mut self, input: impl Into<OwnedFd>, signals: impl AsFd) -> io::Result<()> {
        let mut input = File::from(input.into());
        self.input = Some(input.try_clone()?);
        let mut open = true;
        let result = loop {
            while let Some(request) = self.lines.next_request() {
                self.answer(request);
                self.tick();
            }
            self.tick();
            if !open || self.abandoned {
                break Ok(());
            }
            match self.wait([input.as_fd(), signals.as_fd()], None) {
                Ok([_, true]) => break Ok(()),
                Ok([true, _]) => match self.lines.fill(&mut input) {
                    Ok(more) => open = more,
                    Err(error) => break Err(error),
                },
                Ok(_) => {}
                Err(error) => break Err(error),
            }
        };
        self.stop();
        result
    }

    fn answer(&mut self, request: Result<Json>) {
        let outdated = self.session.is_some()
            && operation(&request) == Some("haptic")
            && self.lines.peek().and_then(operation) == Some("haptic");
        let reply = match request {
            Ok(request) if outdated => protocol::reply(request["id"].as_i64(), Ok(Json::Null)),
            Ok(request) => self.handle(&request),
            Err(error) => protocol::reply(None, Err(error)),
        };
        self.send(&reply);
    }

    fn serve_session(&mut self) {
        if self.session.is_none() {
            return;
        }
        if let Some(input) = &self.input
            && let Ok([true]) = self.wait([input.as_fd()], Some(Duration::ZERO))
        {
            // `run` reads again after this request and reports a lasting error.
            let _ = self.lines.fill(&mut &*input);
        }
        while let Some("configure" | "haptic" | "stop") = self.lines.peek().and_then(operation)
            && let Some(request) = self.lines.next_request()
        {
            self.answer(request);
        }
        self.tick();
    }

    pub fn handle(&mut self, request: &Json) -> Json {
        let result = match request["op"].as_str() {
            Some("scan") => Ok(self.scan()),
            Some("write") => self.write(request),
            Some("battery") => self.battery(request),
            Some("recover") => self.recover(request),
            Some("switch_host") => self.switch_host(request),
            Some("listen") => self.listen(request),
            Some("configure" | "haptic") => self.command(request),
            Some("stop") => {
                self.stop();
                Ok(Json::Null)
            }
            _ => Err(anyhow!("Unknown operation; use scan or write")),
        };
        protocol::reply(request["id"].as_i64(), result)
    }

    fn listen(&mut self, request: &Json) -> Result<Json> {
        let id = request["id"]
            .as_i64()
            .context("An integer request id is required")?;
        ensure!(
            self.session.is_none(),
            "Mouse integration is already running."
        );
        let request = listener::Request::parse(request)?;
        let events = match listener::find(&self.hardware, &request) {
            Err(error) => listener::refused(&error),
            Ok(mut dev) => match Listener::start(&mut dev, &request, &self.journals) {
                Ok((listener, events)) => {
                    self.session = Some(Session { id, dev, listener });
                    events
                }
                Err(events) => events,
            },
        };
        self.emit(id, events);
        Ok(Json::Null)
    }

    fn command(&mut self, request: &Json) -> Result<Json> {
        let session = self
            .session
            .as_mut()
            .context("Mouse integration is not running.")?;
        let events = session.listener.on_command(&mut session.dev, request);
        let id = session.id;
        self.emit(id, events);
        Ok(Json::Null)
    }

    pub fn tick(&mut self) {
        if let Some(session) = &mut self.session {
            let events = session.listener.on_tick(&mut session.dev);
            let id = session.id;
            self.emit(id, events);
        }
    }

    pub fn stop(&mut self) {
        if let Some(session) = &mut self.session {
            let events = session.listener.stop(&mut session.dev);
            let id = session.id;
            self.emit(id, events);
        }
    }

    fn emit(&mut self, session: i64, events: Vec<Event>) {
        if let Some(Event::Stopped { .. }) = events.last() {
            // Releases the locks before anybody hears that the mouse is free.
            self.session = None;
        }
        for event in events {
            match serde_json::to_value(event) {
                Ok(Json::Object(mut event)) => {
                    event.insert("session".into(), session.into());
                    self.send(&event);
                }
                _ => self.abandoned = true,
            }
        }
    }

    fn send(&mut self, message: &impl Serialize) {
        let sent = serde_json::to_vec(message)
            .map_err(io::Error::from)
            .and_then(|mut line| {
                line.push(b'\n');
                self.output.write_all(&line)?;
                self.output.flush()
            });
        self.abandoned |= sent.is_err();
    }

    pub fn wait<const N: usize>(
        &self,
        inputs: [BorrowedFd; N],
        limit: Option<Duration>,
    ) -> io::Result<[bool; N]> {
        let session = self.session.as_ref();
        let due = session.map(|session| {
            let deadline = session.listener.deadline();
            deadline.saturating_duration_since(session.dev.now())
        });
        let timeout = match due.into_iter().chain(limit).min() {
            Some(timeout) => poll_timeout(timeout),
            None => -1,
        };
        let mouse = session.and_then(|session| session.dev.fd());
        let mut polled: Vec<_> = inputs
            .iter()
            .map(AsRawFd::as_raw_fd)
            .chain(mouse)
            .map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        // SAFETY: `polled` outlives the call, and its descriptors are borrowed or belong to `self`.
        let ready =
            unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, timeout) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
            return Ok([false; N]);
        }
        Ok(std::array::from_fn(|index| polled[index].revents != 0))
    }

    fn scan(&mut self) -> Json {
        let mut diagnostics = Vec::new();
        let devices: Vec<_> = receiver::devices(&self.hardware, None, &mut diagnostics)
            .into_iter()
            .map(|mut dev| {
                let mut entry = Entry {
                    id: dev.id(),
                    name: dev.name.clone(),
                    online: false,
                    path: dev.path.clone(),
                    number: dev.number,
                    battery: BatteryReply::default(),
                    stable_id: None,
                    identity_source: None,
                    easy_switch: EasySwitch::default(),
                    settings: Vec::new(),
                };
                if dev.online() {
                    self.inspect(&mut dev, &mut entry, &mut diagnostics);
                }
                entry
            })
            .collect();
        json!({"devices": devices, "diagnostics": diagnostics})
    }

    fn inspect(&mut self, dev: &mut Device, entry: &mut Entry, diagnostics: &mut Vec<Diagnostic>) {
        let mut failed = |dev: &mut Device, message: String| {
            diagnostics.push(Diagnostic::new(&dev.path, message));
            dev.ping().unwrap_or(false)
        };
        let battery = match BatteryReply::read(dev) {
            Ok(battery) => battery,
            Err(error) if failed(dev, format!("Battery: {error}")) => BatteryReply::default(),
            Err(_) => return,
        };
        let stable_id = dev.stable_identity().or_else(|| dev.stable_identity());
        let easy_switch = match features::easy_switch(dev) {
            Ok(channels) => channels,
            Err(error) if failed(dev, format!("Easy-Switch: {error}")) => EasySwitch::default(),
            Err(_) => return,
        };
        let mut settings = Vec::new();
        for setting in Setting::ALL {
            let descriptor = Capability::discover(dev, setting)
                .and_then(|found| found.map(|found| found.describe(dev)).transpose());
            match descriptor {
                Ok(descriptor) => settings.extend(descriptor),
                Err(error) if failed(dev, format!("{}: {error}", setting.name())) => {}
                Err(_) => return,
            }
            self.serve_session();
        }
        entry.online = true;
        entry.battery = battery;
        entry.identity_source = stable_id
            .as_ref()
            .and_then(|identity| Some(identity.split_once(':')?.0.to_owned()));
        entry.stable_id = stable_id;
        entry.easy_switch = easy_switch;
        entry.settings = settings;
    }

    fn write(&mut self, request: &Json) -> Result<Json> {
        let target = device_id(request)?;
        let setting = request["setting"]
            .as_str()
            .and_then(Setting::from_name)
            .context("Setting is not supported by this application")?;
        let value = request
            .get("value")
            .context("A setting value is required")?;
        let mut diagnostics = Vec::new();
        let Some(mut dev) = receiver::devices(&self.hardware, Some(target), &mut diagnostics).pop()
        else {
            bail!(
                "Device is unavailable; scan again{}",
                receiver::details(&diagnostics)
            );
        };
        let dev = &mut dev;
        ensure!(dev.online(), "Device is offline; wake it and scan again");
        let expected = match request.get("expected_stable_id") {
            Some(_) => Some(expected_identity(request)?),
            None => None,
        };
        let identity = dev.require_identity(expected)?;
        let capability = Capability::discover(dev, setting)?
            .context("Setting is not supported by the connected device")?;
        let current = capability.describe(dev)?.value;
        let key = request.get("key").filter(|key| !key.is_null());
        let change = capability.check(value, key)?;
        let related = match setting {
            Setting::SmartShift | Setting::ScrollRatchetTorque => Some(Setting::ScrollRatchet),
            Setting::ScrollRatchet => Some(Setting::SmartShift),
            _ => None,
        };
        let mut refresh_required = false;
        let related = related.and_then(|related| {
            let found = Capability::discover(dev, related);
            refresh_required = found.is_err();
            found.ok().flatten()
        });
        if setting == Setting::SmartShift
            && current == Some(Value::Number(1))
            && let Some(ratchet) = &related
            && ratchet.read(dev)? == Some(Value::Number(1))
        {
            bail!(
                "The wheel is in free spin. Switch it to Ratcheted to change the SmartShift threshold"
            );
        }
        if setting == Setting::HapticPlay && matches!(features::haptics_enabled(dev), Ok(false)) {
            bail!("Haptics are off. Raise the haptic strength above 0 to play a waveform");
        }
        {
            let _ownership = if setting == Setting::ReprogrammableKeys {
                let ownership = Ownership::acquire(&identity, &self.journals)?;
                ensure!(
                    ownership.read()?.is_none(),
                    "Recover previous button reporting before changing button mappings"
                );
                Some(ownership)
            } else {
                None
            };
            dev.require_identity(Some(&identity))?;
            capability.write(dev, change)?;
        }
        let mut response = Map::new();
        response.insert("value".into(), json!(capability.confirm(dev, change)?));
        if let Some(related) = related {
            match related.read(dev) {
                Ok(value) => {
                    response.insert("values".into(), json!({related.setting.name(): value}));
                }
                Err(_) => refresh_required = true,
            }
        }
        if refresh_required {
            response.insert("refresh_required".into(), true.into());
        }
        Ok(response.into())
    }

    fn verified(&self, request: &Json) -> Result<(Device, String)> {
        let expected = expected_identity(request)?;
        let target = device_id(request)?;
        let mut dev = receiver::devices(&self.hardware, Some(target), &mut Vec::new())
            .pop()
            .context("Selected mouse is unavailable; wake it and refresh")?;
        ensure!(dev.online(), "Mouse is offline; wake it and refresh");
        let identity = dev.require_identity(Some(expected))?;
        Ok((dev, identity))
    }

    fn battery(&self, request: &Json) -> Result<Json> {
        let (mut dev, identity) = self.verified(request)?;
        let battery = BatteryReply::read(&mut dev).unwrap_or_default();
        let mut response = json!({"stable_id": identity});
        if let (Json::Object(response), Json::Object(battery)) =
            (&mut response, serde_json::to_value(battery)?)
        {
            response.extend(battery);
        }
        Ok(response)
    }

    fn recover(&self, request: &Json) -> Result<Json> {
        let (mut dev, identity) = self.verified(request)?;
        let _configuration = reporting::configuration_lock(&identity, &self.journals)?;
        let ownership = Ownership::acquire(&identity, &self.journals)?;
        listener::recover_reporting(&mut dev, &ownership)?;
        Ok(json!({"restored": true}))
    }

    fn switch_host(&self, request: &Json) -> Result<Json> {
        let (mut dev, identity) = self.verified(request)?;
        let _configuration = reporting::configuration_lock(&identity, &self.journals)?;
        let ownership = Ownership::acquire(&identity, &self.journals)?;
        ensure!(
            ownership.read()?.is_none(),
            "Previous mouse reporting needs recovery before switching computers"
        );
        let index = request["index"]
            .as_i64()
            .context("Host channel must be an integer")?;
        let channels = features::easy_switch(&mut dev)?;
        let host = channels
            .hosts
            .iter()
            .find(|host| i64::from(host.index) == index)
            .context("Host channel is unavailable")?;
        if Some(host.index) == channels.current {
            return Ok(
                json!({"requested": false, "message": "This computer is already selected."}),
            );
        }
        ensure!(
            host.paired == Some(true),
            "This channel has no confirmed paired computer; refresh before switching"
        );
        dev.require_identity(Some(&identity))?;
        features::switch_host(&mut dev, host.index)?;
        Ok(json!({"requested": true, "message": "Switch requested; mouse may disconnect."}))
    }
}

pub fn serve(software_id: u8) -> Result<()> {
    let signals = signals()?;
    // Not `Stdin`: it reads ahead, and `wait` cannot see what is left in its buffer.
    let input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let hardware = Hardware::system().with_software_id(software_id);
    let mut engine = Engine::new(hardware, reporting::reporting_dir(), io::stdout());
    Ok(engine.run(input, signals)?)
}

// Call this before starting any thread, because threads inherit which signals are blocked.
pub fn signals() -> io::Result<OwnedFd> {
    // SAFETY: `sigemptyset` initializes the zeroed set, and nothing else owns the new descriptor.
    unsafe {
        let mut set = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&mut set, signal);
        }
        let fd = libc::signalfd(-1, &set, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK);
        if fd < 0 || libc::sigprocmask(libc::SIG_BLOCK, &set, ptr::null_mut()) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedFd::from_raw_fd(fd))
    }
}

fn operation(request: &Result<Json>) -> Option<&str> {
    request.as_ref().ok()?["op"].as_str()
}

fn device_id(request: &Json) -> Result<&str> {
    request["device_id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.chars().count() <= 1024)
        .context("A valid device_id is required")
}

fn expected_identity(request: &Json) -> Result<&str> {
    request["expected_stable_id"]
        .as_str()
        .filter(|identity| valid_identity(identity))
        .context("A verified expected mouse identity is required")
}
