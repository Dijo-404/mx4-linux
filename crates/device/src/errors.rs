//! Readable hardware failures with enough protocol detail for diagnosis.

use std::{fmt, io};

/// Why a HID++ request produced no usable answer.
#[derive(Debug)]
pub enum HidppError {
    /// The device answered a feature call with an error code.
    Rejected { code: u8, request: u16 },
    /// The device does not have this feature.
    Unsupported { feature: u16 },
    /// Nothing came back in time, or the receiver could not reach the mouse.
    NoReply,
    /// A matching reply was shorter than the protocol requires.
    Incomplete,
    /// The HID device disappeared; only reopening it can help.
    Disconnected(io::Error),
}

impl fmt::Display for HidppError {
    // Logitech's vendor error (5) does not tell that a device is asleep or broken, so no guess is made.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected { code, request } => {
                let message = match code {
                    1 => "The mouse reported an unknown error.",
                    2 => "The mouse rejected a request parameter.",
                    3 => "The mouse rejected a value outside its supported range.",
                    4 => "The mouse reported a hardware error.",
                    5 => "The mouse rejected this request with a device-specific error.",
                    6 => "The mouse did not recognize the requested feature.",
                    7 => "The mouse did not recognize the requested operation.",
                    8 => "The mouse is busy. Try again.",
                    9 => "The mouse does not support this request.",
                    _ => "The mouse rejected this request.",
                };
                write!(
                    f,
                    "{message} (HID++ error 0x{code:02X}, request 0x{request:04X})"
                )
            }
            Self::Unsupported { feature } => write!(
                f,
                "The mouse does not support HID++ feature 0x{feature:04X}."
            ),
            Self::NoReply => f.write_str("No reply from device."),
            Self::Incomplete => f.write_str("The mouse sent an incomplete reply."),
            Self::Disconnected(error) => write!(f, "The connection to the mouse was lost: {error}"),
        }
    }
}

impl std::error::Error for HidppError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_error_keeps_its_diagnostic_without_guessing_a_hardware_fault() {
        assert_eq!(
            HidppError::Rejected {
                code: 5,
                request: 2893
            }
            .to_string(),
            "The mouse rejected this request with a device-specific error. (HID++ error 0x05, request 0x0B4D)"
        );
    }

    #[test]
    fn protocol_errors_keep_their_specific_meaning_and_code() {
        for (code, meaning) in [
            (1, "unknown error"),
            (2, "request parameter"),
            (3, "supported range"),
            (4, "hardware error"),
            (6, "requested feature"),
            (7, "requested operation"),
            (8, "busy. Try again"),
            (9, "does not support"),
            (0xFE, "rejected this request"),
        ] {
            let message = HidppError::Rejected {
                code,
                request: 0x023D,
            }
            .to_string();
            assert!(message.contains(meaning), "{message}");
            assert!(
                message.contains(&format!("HID++ error 0x{code:02X}")),
                "{message}"
            );
            assert!(message.contains("request 0x023D"), "{message}");
        }
        assert_eq!(HidppError::NoReply.to_string(), "No reply from device.");
    }
}
