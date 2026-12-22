//! Raw HID reports through /dev/hidraw*, found through /sys/class/hidraw.

use std::{
    cell::RefCell,
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::fd::{AsRawFd, RawFd},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    thread,
    time::{Duration, Instant},
};

use crate::hidpp::{Channel, SOFTWARE_ID};

/// Where the kernel lists HID devices.
pub const SYSTEM_CLASS: &str = "/sys/class/hidraw";
const LOGITECH: u32 = 0x046D;
const BOLT_RECEIVER: u32 = 0xC548;
/// MX Master 4 and its Business/Mac variants, over Bluetooth and in the records of a receiver.
pub(crate) const PRODUCTS: [u32; 2] = [0xB042, 0xB048];
const USB: u32 = 3;
const BLUETOOTH: u32 = 5;
const RETRY_DELAY: Duration = Duration::from_millis(100);

/// One open HID device. Tests plug in a simulated mouse here.
pub trait Transport {
    fn write(&mut self, report: &[u8]) -> io::Result<()>;
    /// The next input report, or `None` only once `timeout` has passed completely.
    fn read(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>>;
    /// The clock all deadlines use, so that a simulation can run without waiting.
    fn now(&self) -> Instant {
        Instant::now()
    }
    /// For polling the device together with other descriptors.
    fn fd(&self) -> Option<RawFd> {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connection {
    Bolt,
    Bluetooth,
}

/// A hidraw interface that speaks HID++.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub path: PathBuf,
    pub connection: Connection,
}

type Opener = Box<dyn Fn(&Path) -> io::Result<Box<dyn Transport>>>;

/// Where HID devices are listed and how a listed one is opened.
pub struct Hardware {
    class: PathBuf,
    open: Opener,
    software_id: u8,
    channels: RefCell<HashMap<PathBuf, Weak<RefCell<Channel>>>>,
}

impl Hardware {
    /// The devices of this computer.
    pub fn system() -> Self {
        Self::new(SYSTEM_CLASS, |path| Ok(Box::new(Hidraw::open(path)?)))
    }

    pub fn new(
        class: impl Into<PathBuf>,
        open: impl Fn(&Path) -> io::Result<Box<dyn Transport>> + 'static,
    ) -> Self {
        Self {
            class: class.into(),
            open: Box::new(open),
            software_id: SOFTWARE_ID,
            channels: RefCell::default(),
        }
    }

    /// Mark requests with another software ID than the device process.
    pub fn with_software_id(self, software_id: u8) -> Self {
        Self {
            software_id,
            ..self
        }
    }

    /// Bolt receivers and directly connected mice, in device order. Opens nothing.
    pub fn nodes(&self) -> Vec<Node> {
        let mut numbers: Vec<u32> = fs::read_dir(&self.class)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                entry
                    .file_name()
                    .to_str()?
                    .strip_prefix("hidraw")?
                    .parse()
                    .ok()
            })
            .collect();
        numbers.sort_unstable();
        numbers
            .into_iter()
            .filter_map(|number| self.node(number))
            .collect()
    }

    fn node(&self, number: u32) -> Option<Node> {
        let name = format!("hidraw{number}");
        let device = self.class.join(&name).join("device");
        let connection = connection(&fs::read_to_string(device.join("uevent")).ok()?)?;
        // A receiver has one hidraw node per USB interface; only one of them carries HID++.
        speaks_hidpp(&fs::read(device.join("report_descriptor")).ok()?).then(|| Node {
            path: Path::new("/dev").join(name),
            connection,
        })
    }

    /// Open a node, or share it with the devices that already use it.
    ///
    /// A second descriptor would get a copy of every reply and event: the listener's own queue holds
    /// only 64 reports, so a scan next to it could push button releases out.
    pub(crate) fn channel(&self, node: &Node) -> io::Result<Rc<RefCell<Channel>>> {
        let mut channels = self.channels.borrow_mut();
        if let Some(channel) = channels.get(&node.path).and_then(Weak::upgrade) {
            return Ok(channel);
        }
        let channel = Rc::new(RefCell::new(Channel::new(
            (self.open)(&node.path)?,
            self.software_id,
        )));
        channels.insert(node.path.clone(), Rc::downgrade(&channel));
        Ok(channel)
    }
}

/// Match the bus as well: a mouse behind a receiver can appear as a USB child with the same product ID.
fn connection(uevent: &str) -> Option<Connection> {
    let id = uevent
        .lines()
        .find_map(|line| line.strip_prefix("HID_ID="))?;
    let mut fields = id
        .trim()
        .split(':')
        .map(|field| u32::from_str_radix(field, 16).ok());
    match (fields.next()??, fields.next()??, fields.next()??) {
        (USB, LOGITECH, BOLT_RECEIVER) => Some(Connection::Bolt),
        (BLUETOOTH, LOGITECH, product) if PRODUCTS.contains(&product) => {
            Some(Connection::Bluetooth)
        }
        _ => None,
    }
}

/// Whether a report descriptor declares the short (0x10) or long (0x11) HID++ input report.
fn speaks_hidpp(mut descriptor: &[u8]) -> bool {
    let (mut size, mut count, mut id) = (0u32, 0u32, 0u32);
    let mut saved = Vec::new();
    let (mut short_bits, mut long_bits) = (0u32, 0u32);
    while let [prefix, rest @ ..] = descriptor {
        if *prefix == 0xFE {
            // Long item: length, tag, data.
            let length = rest.first().map_or(0, |length| usize::from(*length) + 2);
            descriptor = rest.get(length..).unwrap_or_default();
            continue;
        }
        let length = [0, 1, 2, 4][usize::from(prefix & 3)];
        let Some((data, next)) = rest.split_at_checked(length) else {
            break;
        };
        descriptor = next;
        let value = data
            .iter()
            .rev()
            .fold(0, |value, byte| value << 8 | u32::from(*byte));
        match prefix & 0xFC {
            0x74 => size = value,
            0x84 => id = value,
            0x94 => count = value,
            0xA4 => saved.push((size, count, id)),
            0xB4 => (size, count, id) = saved.pop().unwrap_or((size, count, id)),
            0x80 => {
                let bits = size.saturating_mul(count);
                match id {
                    0x10 => short_bits = short_bits.saturating_add(bits),
                    0x11 => long_bits = long_bits.saturating_add(bits),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    short_bits == 6 * 8 || long_bits == 19 * 8
}

/// A real device node.
pub struct Hidraw(File);

impl Hidraw {
    pub fn open(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let mut attempt = 1;
        loop {
            match OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(path)
            {
                Ok(file) => return Ok(Self(file)),
                // udev may still be applying the access rule to a new node.
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied && attempt < 3 => {
                    attempt += 1;
                    thread::sleep(RETRY_DELAY);
                }
                Err(error) => return Err(error),
            }
        }
    }
}

impl Transport for Hidraw {
    fn write(&mut self, report: &[u8]) -> io::Result<()> {
        let mut attempt = 1;
        loop {
            match self.0.write(report) {
                Ok(written) if written == report.len() => return Ok(()),
                Ok(written) => {
                    return Err(io::Error::other(format!(
                        "written {written} bytes out of expected {}",
                        report.len()
                    )));
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                // The USB control endpoint stalls briefly while the receiver is busy.
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe && attempt < 3 => {
                    attempt += 1;
                    thread::sleep(RETRY_DELAY);
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn read(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let mut poll = libc::pollfd {
                fd: self.0.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // Round up, or the last fraction of a millisecond would be a busy loop.
            let wait = left.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32;
            // SAFETY: `poll` is one valid pollfd for the whole call and its descriptor is owned by `self`.
            match unsafe { libc::poll(&mut poll, 1, wait) } {
                0 if left.is_zero() => return Ok(None),
                0 => continue,
                -1 => {
                    let error = io::Error::last_os_error();
                    if error.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(error);
                }
                _ => {}
            }
            let mut report = vec![0; 64];
            match self.0.read(&mut report) {
                // Readable without data means end of file: the device was removed.
                Ok(0) => return Err(io::Error::from_raw_os_error(libc::ENODEV)),
                Ok(length) => {
                    report.truncate(length);
                    return Ok(Some(report));
                }
                Err(error)
                    if error.kind() == io::ErrorKind::Interrupted
                        || error.kind() == io::ErrorKind::WouldBlock
                            && poll.revents & libc::POLLIN != 0 => {}
                Err(error) => return Err(error),
            }
        }
    }

    fn fd(&self) -> Option<RawFd> {
        Some(self.0.as_raw_fd())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::{fd::OwnedFd, unix::net::UnixDatagram};

    #[test]
    fn only_supported_interfaces_match() {
        for (id, expected) in [
            ("0003:0000046D:0000C548", Some(Connection::Bolt)),
            ("0005:0000046D:0000B042", Some(Connection::Bluetooth)),
            ("0005:0000046D:0000B048", Some(Connection::Bluetooth)),
            ("0003:0000046D:0000C52B", None),
            ("0003:0000320F:0000C548", None),
            ("0003:0000046D:0000B042", None),
            ("0005:0000046D:0000C548", None),
            ("0003:0000046D", None),
            ("", None),
        ] {
            assert_eq!(
                connection(&format!("HID_NAME=Mouse\nHID_ID={id}\n")),
                expected,
                "{id}"
            );
        }
        assert_eq!(connection("HID_NAME=Mouse\n"), None);
    }

    #[test]
    fn hidpp_interface_is_recognized_by_its_report_descriptor() {
        let short = [
            0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x85, 0x10, 0x75, 0x08, 0x95, 0x06, 0x81,
            0x00, 0xC0,
        ];
        let long = [
            0x06, 0x00, 0xFF, 0x09, 0x02, 0xA1, 0x01, 0x85, 0x11, 0x75, 0x08, 0x95, 0x13, 0x81,
            0x00, 0xC0,
        ];
        assert!(speaks_hidpp(&short));
        assert!(speaks_hidpp(&long));
        assert!(speaks_hidpp(&[&short[..], &long[..]].concat()));
        // Report size and count restored by Pop, after an unrelated long item.
        let pushed = [
            0x85, 0x11, 0x75, 0x08, 0x95, 0x13, 0xA4, 0x75, 0x01, 0x95, 0x01, 0xB4, 0xFE, 0x02,
            0xF0, 0x81, 0x81, 0x81, 0x00,
        ];
        assert!(speaks_hidpp(&pushed));
        let mouse = [
            0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x85, 0x02, 0x75, 0x01, 0x95, 0x10, 0x81, 0x02,
            0xC0,
        ];
        assert!(!speaks_hidpp(&mouse));
        let output_only = [0x85, 0x11, 0x75, 0x08, 0x95, 0x13, 0x91, 0x00];
        assert!(!speaks_hidpp(&output_only));
        for end in 0..short.len() - 2 {
            assert!(!speaks_hidpp(&short[..end]), "truncated at {end}");
        }
        assert!(!speaks_hidpp(&[0xB4, 0xFE]));
    }

    #[test]
    fn reads_wait_for_the_whole_timeout_and_report_removal() -> io::Result<()> {
        let (ours, theirs) = UnixDatagram::pair()?;
        ours.set_nonblocking(true)?;
        let mut hidraw = Hidraw(File::from(OwnedFd::from(ours)));
        let started = Instant::now();
        assert_eq!(hidraw.read(Duration::from_millis(20))?, None);
        assert!(started.elapsed() >= Duration::from_millis(20));
        theirs.send(&[0x10, 1, 2])?;
        theirs.send(&[0x11, 3])?;
        assert_eq!(hidraw.read(Duration::ZERO)?, Some(vec![0x10, 1, 2]));
        assert_eq!(hidraw.read(Duration::from_secs(5))?, Some(vec![0x11, 3]));
        assert_eq!(hidraw.read(Duration::ZERO)?, None);
        hidraw.write(&[0x10, 9])?;
        let mut buffer = [0; 8];
        assert_eq!(theirs.recv(&mut buffer)?, 2);
        assert!(hidraw.fd().is_some());
        Ok(())
    }

    #[test]
    fn removed_device_is_an_error_not_a_timeout() -> io::Result<()> {
        let (reader, writer) = io::pipe()?;
        drop(writer);
        let mut hidraw = Hidraw(File::from(OwnedFd::from(reader)));
        assert!(hidraw.read(Duration::from_millis(5)).is_err());
        Ok(())
    }
}
