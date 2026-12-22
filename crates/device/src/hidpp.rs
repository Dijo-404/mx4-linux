//! HID++ messages: requests, replies, errors and notifications on one open HID device.
//!
//! Written from the protocol behaviour of Solaar 1.1.20 (GPL-2.0-or-later), `logitech_receiver/base.py`.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    os::fd::RawFd,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use crate::{errors::HidppError, features::Control, hidraw::Transport};

/// Marks the requests of the device process, so replies to Solaar (0x0B) or other HID++ programs are
/// never taken for ours. The high bit keeps replies distinct from notifications, which carry software
/// ID 0. Every program gets a copy of every reply, and the reply to a feature lookup does not name the
/// feature, so no two programs may share an ID. MX4 Linux 0.2 used 0x0C and 0x0D.
pub const SOFTWARE_ID: u8 = 0x09;
/// For programs that run next to the device process, only one of them at a time.
pub const ONE_SHOT_SOFTWARE_ID: u8 = 0x0E;
/// Device number of the receiver itself, and of a directly connected mouse.
pub const DIRECT: u8 = 0xFF;
/// HID++ 1.0 receiver notification: a paired device connected or disconnected.
pub const LINK_NOTIFICATION: u8 = 0x41;

const SHORT: u8 = 0x10;
const LONG: u8 = 0x11;
const SHORT_PAYLOAD: usize = 5;
const LONG_PAYLOAD: usize = 18;
/// A request to the mouse goes over the air and may have to wake it.
const DEVICE_TIMEOUT: Duration = Duration::from_secs(4);
const RECEIVER_TIMEOUT: Duration = Duration::from_millis(900);
const LONG_REGISTER_TIMEOUT: Duration = Duration::from_millis(1800);

type Result<T> = std::result::Result<T, HidppError>;

/// Something the device reported without being asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    /// Receiver slot, or `DIRECT`.
    pub number: u8,
    /// HID++ 2.0 feature index, or HID++ 1.0 notification type.
    pub sub_id: u8,
    /// HID++ 2.0 event number in the high nibble.
    pub address: u8,
    /// 3 bytes from a short report, 16 from a long one.
    pub data: Vec<u8>,
}

/// A valid HID++ input report without its report ID.
struct Message {
    short: bool,
    number: u8,
    payload: Vec<u8>,
}

impl Message {
    /// Other reports share the interface (mouse movement over Bluetooth), so anything else is skipped.
    fn parse(report: &[u8]) -> Option<Self> {
        let short = match (report.first()?, report.len()) {
            (&SHORT, 7) => true,
            (&LONG, 20) => false,
            _ => return None,
        };
        Some(Self {
            short,
            number: report[1],
            payload: report[2..].to_vec(),
        })
    }

    fn notification(self) -> Option<Notification> {
        let (sub_id, address) = (self.payload[0], self.payload[1]);
        let reply = sub_id & 0x80 != 0; // register access or an error
        let event = address & 0x0F == 0;
        (!reply && (sub_id >= 0x40 || sub_id != 0 && event)).then(|| Notification {
            number: self.number,
            sub_id,
            address,
            data: self.payload[2..].to_vec(),
        })
    }
}

enum Answer {
    Reply(Vec<u8>),
    /// HID++ 1.0 error: the receiver cannot reach the device or has no such register.
    Refused,
}

/// One open HID device: a receiver shared by its paired devices, or a mouse itself.
pub(crate) struct Channel {
    transport: Box<dyn Transport>,
    /// Notifications in arrival order while somebody listens; dropped otherwise.
    queue: Option<VecDeque<Notification>>,
    mark: u8,
    software_id: u8,
}

impl Channel {
    pub(crate) fn new(transport: Box<dyn Transport>, software_id: u8) -> Self {
        Self {
            transport,
            software_id,
            queue: None,
            mark: 0,
        }
    }

    /// Read or write a receiver register.
    pub(crate) fn register<const N: usize>(
        &mut self,
        request: u16,
        params: &[u8],
    ) -> Result<[u8; N]> {
        let timeout = if request >> 8 == 0x83 {
            LONG_REGISTER_TIMEOUT
        } else {
            RECEIVER_TIMEOUT
        };
        // These two registers hold one record per parameter and repeat it in the reply.
        let echoed = matches!(request, 0x83B5 | 0x81F1);
        let wanted = |reply: &[u8]| !echoed || reply.first() == params.first();
        match self.exchange(DIRECT, request, params, false, timeout, wanted)? {
            Answer::Reply(reply) => take(&reply),
            Answer::Refused => Err(HidppError::NoReply),
        }
    }

    fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
        self.transport
            .read(timeout)
            .map_err(HidppError::Disconnected)
    }

    fn keep(&mut self, message: Message) {
        if let Some(queue) = &mut self.queue {
            queue.extend(message.notification());
        }
    }

    fn send(&mut self, number: u8, request: u16, params: &[u8], long: bool) -> Result<()> {
        // Whatever is already waiting cannot be the answer to a request that was not sent yet.
        while let Some(report) = self.receive(Duration::ZERO)? {
            if let Some(message) = Message::parse(&report) {
                self.keep(message);
            }
        }
        let mut report = Vec::with_capacity(2 + LONG_PAYLOAD);
        let long = long || 2 + params.len() > SHORT_PAYLOAD;
        report.extend([if long { LONG } else { SHORT }, number]);
        report.extend(request.to_be_bytes());
        report.extend(params);
        debug_assert!(params.len() <= LONG_PAYLOAD - 2);
        report.resize(2 + if long { LONG_PAYLOAD } else { SHORT_PAYLOAD }, 0);
        self.transport
            .write(&report)
            .map_err(HidppError::Disconnected)
    }

    fn exchange(
        &mut self,
        number: u8,
        request: u16,
        params: &[u8],
        long: bool,
        timeout: Duration,
        wanted: impl Fn(&[u8]) -> bool,
    ) -> Result<Answer> {
        self.send(number, request, params, long)?;
        let id = request.to_be_bytes();
        // One fixed deadline: traffic of another device on the receiver must not extend it.
        let deadline = self.transport.now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(self.transport.now());
            let Some(report) = self.receive(left)? else {
                return Err(HidppError::NoReply);
            };
            let Some(message) = Message::parse(&report) else {
                continue;
            };
            // A Bluetooth mouse may answer as device 0x00 although it is addressed as 0xFF.
            if message.number == number || message.number == !number {
                let payload = &message.payload;
                if payload[..2] == id && wanted(&payload[2..]) {
                    return Ok(Answer::Reply(payload[2..].to_vec()));
                }
                if payload[1..3] == id {
                    match payload[0] {
                        0x8F if message.short => return Ok(Answer::Refused),
                        0xFF => {
                            return Err(HidppError::Rejected {
                                code: payload[3],
                                request,
                            });
                        }
                        _ => {}
                    }
                }
            }
            self.keep(message);
        }
    }

    fn poll(&mut self, timeout: Duration) -> Result<Option<Notification>> {
        let deadline = self.transport.now() + timeout;
        loop {
            if let Some(notification) = self.queue.as_mut().and_then(VecDeque::pop_front) {
                return Ok(Some(notification));
            }
            let left = deadline.saturating_duration_since(self.transport.now());
            let Some(report) = self.receive(left)? else {
                return Ok(None);
            };
            if let Some(notification) = Message::parse(&report).and_then(Message::notification) {
                return Ok(Some(notification));
            }
            // Mouse movement over Bluetooth can keep the device readable; still return in time.
            if left.is_zero() {
                return Ok(None);
            }
        }
    }
}

fn take<const N: usize>(reply: &[u8]) -> Result<[u8; N]> {
    reply.first_chunk().copied().ok_or(HidppError::Incomplete)
}

/// Where the mouse keeps a feature, from its feature table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Feature {
    pub index: u8,
    pub flags: u8,
}

/// A HID++ 2.0 mouse behind a receiver or connected directly.
pub struct Device {
    channel: Rc<RefCell<Channel>>,
    /// The hidraw node, which may be shared with other devices of the same receiver.
    pub path: PathBuf,
    /// Receiver slot, or `DIRECT`.
    pub number: u8,
    pub name: String,
    /// Serial number from the pairing record; only known behind a receiver.
    pub serial: Option<String>,
    online: bool,
    long: bool,
    features: HashMap<u16, Option<Feature>>,
    pub(crate) unit: Option<[u8; 4]>,
    pub(crate) controls: Option<Rc<[Control]>>,
}

impl Device {
    pub(crate) fn new(channel: Rc<RefCell<Channel>>, path: PathBuf, number: u8) -> Self {
        Self {
            channel,
            path,
            number,
            name: String::new(),
            serial: None,
            online: false,
            // Bluetooth has no short reports; behind a receiver they work until HID++ 2.0 is confirmed.
            long: number == DIRECT,
            features: HashMap::new(),
            unit: None,
            controls: None,
        }
    }

    /// The result of the last `ping`.
    pub fn online(&self) -> bool {
        self.online
    }

    /// Whether the mouse answers. Fails only when the HID device itself is gone.
    pub fn ping(&mut self) -> Result<bool> {
        let channel = &mut *self.channel.borrow_mut();
        channel.mark = channel.mark.wrapping_add(1);
        let mark = channel.mark;
        let request = u16::from(0x10 | channel.software_id);
        let answer = channel.exchange(
            self.number,
            request,
            &[0, 0, mark],
            self.long,
            DEVICE_TIMEOUT,
            |reply| reply.get(2) == Some(&mark),
        );
        self.online = match answer {
            Ok(Answer::Reply(reply)) => reply[0] >= 2,
            // The receiver itself answers for a sleeping mouse.
            Ok(Answer::Refused) | Err(HidppError::NoReply | HidppError::Rejected { .. }) => false,
            Err(error) => {
                self.online = false;
                return Err(error);
            }
        };
        self.long |= self.online;
        Ok(self.online)
    }

    /// Look up a feature; the answer is cached unless it was lost.
    pub fn feature(&mut self, feature: u16) -> Result<Feature> {
        if let Some(known) = self.features.get(&feature) {
            return known.ok_or(HidppError::Unsupported { feature });
        }
        let [index, flags] = self.request(0, 0, &feature.to_be_bytes())?;
        let found = (index != 0).then_some(Feature { index, flags });
        self.features.insert(feature, found);
        found.ok_or(HidppError::Unsupported { feature })
    }

    /// Call a feature function (`0x10` is function 1) and return the first `N` bytes of its reply.
    pub fn call<const N: usize>(
        &mut self,
        feature: u16,
        function: u8,
        params: &[u8],
    ) -> Result<[u8; N]> {
        let index = self.feature(feature)?.index;
        self.request(index, function, params)
    }

    /// Call a function that is never answered, such as switching to another computer.
    pub fn call_without_reply(&mut self, feature: u16, function: u8, params: &[u8]) -> Result<()> {
        let index = self.feature(feature)?.index;
        let mut channel = self.channel.borrow_mut();
        let request = u16::from_be_bytes([index, function | channel.software_id]);
        channel.send(self.number, request, params, self.long)
    }

    fn request<const N: usize>(
        &mut self,
        index: u8,
        function: u8,
        params: &[u8],
    ) -> Result<[u8; N]> {
        let mut channel = self.channel.borrow_mut();
        let request = u16::from_be_bytes([index, function | channel.software_id]);
        match channel.exchange(
            self.number,
            request,
            params,
            self.long,
            DEVICE_TIMEOUT,
            |_| true,
        )? {
            Answer::Reply(reply) => take(&reply),
            Answer::Refused => Err(HidppError::NoReply),
        }
    }

    /// Start or stop keeping notifications that arrive while a request waits for its reply.
    pub fn set_listening(&mut self, listening: bool) {
        self.channel.borrow_mut().queue = listening.then(VecDeque::new);
    }

    /// The next notification of any device on this channel: queued ones first, then new ones.
    /// Before waiting on `fd` with something else, call this with a zero timeout until it returns `None`.
    pub fn poll(&mut self, timeout: Duration) -> Result<Option<Notification>> {
        let mut notification = self.channel.borrow_mut().poll(timeout)?;
        // The same device number quirk as in replies.
        if let Some(notification) = &mut notification
            && notification.number == !self.number
        {
            notification.number = self.number;
        }
        Ok(notification)
    }

    pub fn fd(&self) -> Option<RawFd> {
        self.channel.borrow().transport.fd()
    }

    /// The transport's clock; use it for every deadline around this device.
    pub fn now(&self) -> Instant {
        self.channel.borrow().transport.now()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notification(report: &[u8]) -> Option<Notification> {
        Message::parse(report)?.notification()
    }

    fn long(start: &[u8]) -> Vec<u8> {
        let mut report = start.to_vec();
        report.resize(20, 0);
        report
    }

    #[test]
    fn only_complete_hidpp_reports_are_parsed() {
        for report in [
            &[][..],
            &[0x10],
            &[0x10, 1, 2, 3, 4, 5],
            &[0x11; 7],
            &[0x02; 7],
            &[0x10; 20],
            &[0x20; 15],
        ] {
            assert!(Message::parse(report).is_none(), "{report:?}");
        }
        assert!(Message::parse(&[0x10; 7]).is_some_and(|message| message.short));
        assert!(Message::parse(&[0x11; 20]).is_some_and(|message| !message.short));
    }

    #[test]
    fn notifications_are_told_from_replies() {
        let link = notification(&[0x10, 2, 0x41, 0x10, 0x42, 0x42, 0xB0]);
        assert_eq!(
            link,
            Some(Notification {
                number: 2,
                sub_id: 0x41,
                address: 0x10,
                data: vec![0x42, 0x42, 0xB0]
            })
        );
        assert!(
            notification(&long(&[0x11, 0xFF, 9, 0x10, 1, 2]))
                .is_some_and(|event| event.data.len() == 16)
        );
        for reply in [
            long(&[0x11, 1, 9, 0x19]),       // our reply
            long(&[0x11, 1, 9, 0x2B]),       // Solaar's reply
            long(&[0x11, 1, 0, 0]),          // no operation
            long(&[0x11, 1, 0xFF, 9]),       // HID++ 2.0 error
            vec![0x10, 1, 0x8F, 0, 0, 8, 0], // HID++ 1.0 error
            vec![0x10, 0xFF, 0x81, 0, 0, 0, 0],
        ] {
            assert_eq!(notification(&reply), None, "{reply:?}");
        }
    }
}
