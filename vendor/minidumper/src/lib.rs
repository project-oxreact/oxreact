#![doc = include_str!("../README.md")]

mod errors;

pub use errors::Error;
use std::{fs::File, path::PathBuf};

mod ipc;
pub use ipc::{Client, Server, SocketName};

/// The result of a successful minidump generation.
pub struct MinidumpBinary {
    /// The file the minidump was written to, as provided by [`ServerHandler::create_minidump_file`]
    pub file: File,
    /// The path to the file as provided by [`ServerHandler::create_minidump_file`].
    pub path: PathBuf,
    /// The in-memory contents of the minidump, if available
    pub contents: Option<Vec<u8>>,
}

/// Actions for the [`Server`] message loop to take after a [`ServerHandler`]
/// method is invoked
#[derive(Copy, Clone, PartialEq, Eq)]
pub enum LoopAction {
    /// Exits the message loop, stops processing messages, and disconnects all
    /// connected clients
    Exit,
    /// Continues running the message loop as normal
    Continue,
}

/// Publication result carried in the fixed-size crash acknowledgement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Publication {
    Failed = 0,
    Dump = 1,
    Minimal = 2,
}

impl Publication {
    fn decode(word: Option<u32>) -> Result<Self, Error> {
        match word {
            Some(1) => Ok(Self::Dump),
            Some(2) => Ok(Self::Minimal),
            Some(0) => Err(Error::PublicationFailed),
            Some(_) => Err(Error::ProtocolError("invalid publication outcome")),
            None => Err(Error::AcknowledgementTimeout),
        }
    }
}

#[cfg(test)]
#[test]
fn only_a_published_report_acknowledges_capture() {
    assert_eq!(Publication::decode(Some(1)).unwrap(), Publication::Dump);
    assert_eq!(Publication::decode(Some(2)).unwrap(), Publication::Minimal);
    assert!(matches!(Publication::decode(Some(0)), Err(Error::PublicationFailed)));
    assert!(matches!(Publication::decode(None), Err(Error::AcknowledgementTimeout)));
    assert!(matches!(Publication::decode(Some(3)), Err(Error::ProtocolError(_))));
}

/// Allows user code to hook into the server to avoid hardcoding too many details
pub trait ServerHandler: Send + Sync {
    /// Called when a crash request has been received and a backing file needs
    /// to be created to store it.
    fn create_minidump_file(&self) -> Result<(File, PathBuf), std::io::Error>;
    /// Called when a crash has been fully written as a minidump to the provided
    /// file. Also returns the full heap buffer as well.
    ///
    /// A return value of true indicates that the message loop should exit and
    /// stop processing messages.
    fn on_minidump_created(&self, result: Result<MinidumpBinary, Error>) -> LoopAction;
    /// Override when publication is separate from writing the dump file.
    fn publish(&self, result: Result<MinidumpBinary, Error>) -> (LoopAction, Publication) {
        let status = if result.is_ok() { Publication::Dump } else { Publication::Failed };
        (self.on_minidump_created(result), status)
    }
    /// Called when the client sends a user message sent from the client with
    /// `send_message`
    fn on_message(&self, kind: u32, buffer: Vec<u8>);
    /// Optional allocation function for the buffer used to store a message.
    ///
    /// Defaults to creating a new vec.
    fn message_alloc(&self) -> Vec<u8> {
        Vec::new()
    }
    /// Called when a new client connection has been established with the Server,
    /// with the number of currently active client connections.
    fn on_client_connected(&self, _num_clients: usize) -> LoopAction {
        LoopAction::Continue
    }
    /// Called when a client has disconnected from the Server, with the number
    /// of currently active client connections.
    fn on_client_disconnected(&self, _num_clients: usize) -> LoopAction {
        LoopAction::Continue
    }
}
