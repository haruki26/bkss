use std::{
    io::{self, Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt},
        net::UnixStream,
    },
    path::Path,
    time::Duration,
};

// Keep these public paths for source compatibility.
#[doc(hidden)]
pub const MAX_COMMAND_BYTES: usize = 128;
#[doc(hidden)]
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
#[doc(hidden)]
pub const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const CLIENT_TIMEOUT: Duration = Duration::from_secs(3);
#[doc(hidden)]
pub const SOCKET_MODE: u32 = 0o600;

/// Shared with bkss-integration; not part of the documented API.
#[doc(hidden)]
pub mod internal {
    pub use super::{
        MAX_COMMAND_BYTES, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES, SOCKET_MODE,
        check_owned_private_socket, decode_request_header, valid_command, validate_socket_metadata,
        write_response,
    };
}

/// Synchronous client for an active command source; call it from a worker, not the UI thread.
pub struct CommandIpcClient;

impl CommandIpcClient {
    /// Sends one registered command and waits for its explicit response.
    pub fn send(socket: impl AsRef<Path>, command: &str, payload: &[u8]) -> io::Result<Vec<u8>> {
        if !valid_command(command) || payload.len() > MAX_REQUEST_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid IPC request",
            ));
        }
        let socket = socket.as_ref();
        check_owned_private_socket(socket)?;
        let mut stream = UnixStream::connect(socket)?;
        stream.set_read_timeout(Some(CLIENT_TIMEOUT))?;
        stream.set_write_timeout(Some(CLIENT_TIMEOUT))?;
        let header = encode_request_header(command.len(), payload.len())?;
        stream.write_all(&header)?;
        stream.write_all(command.as_bytes())?;
        stream.write_all(payload)?;

        let mut status = [0_u8; 1];
        stream.read_exact(&mut status)?;
        let mut length = [0_u8; 4];
        stream.read_exact(&mut length)?;
        let length = u32::from_be_bytes(length) as usize;
        if length > MAX_RESPONSE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "IPC response is too large",
            ));
        }
        let mut response = vec![0; length];
        stream.read_exact(&mut response)?;
        if status[0] == 1 {
            Ok(response)
        } else {
            Err(io::Error::other(
                String::from_utf8_lossy(&response).into_owned(),
            ))
        }
    }
}

#[doc(hidden)]
pub fn valid_command(command: &str) -> bool {
    !command.is_empty()
        && command.len() <= MAX_COMMAND_BYTES
        && command
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn encode_request_header(command_len: usize, payload_len: usize) -> io::Result<[u8; 6]> {
    let command_len = u16::try_from(command_len)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "command name is too long"))?;
    let payload_len = u32::try_from(payload_len)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "payload is too large"))?;
    let mut header = [0; 6];
    header[..2].copy_from_slice(&command_len.to_be_bytes());
    header[2..].copy_from_slice(&payload_len.to_be_bytes());
    Ok(header)
}

#[doc(hidden)]
pub fn decode_request_header(header: &[u8; 6]) -> (usize, usize) {
    (
        u16::from_be_bytes([header[0], header[1]]) as usize,
        u32::from_be_bytes([header[2], header[3], header[4], header[5]]) as usize,
    )
}

#[doc(hidden)]
pub fn write_response(stream: &mut impl Write, success: bool, response: &[u8]) -> io::Result<()> {
    stream.write_all(&[u8::from(success)])?;
    stream.write_all(&(response.len() as u32).to_be_bytes())?;
    stream.write_all(response)
}

#[doc(hidden)]
pub fn check_owned_private_socket(path: &Path) -> io::Result<()> {
    validate_socket_metadata(&std::fs::symlink_metadata(path)?)
}

#[doc(hidden)]
pub fn validate_socket_metadata(metadata: &std::fs::Metadata) -> io::Result<()> {
    if !metadata.file_type().is_socket()
        || metadata.uid() != current_uid()?
        || metadata.mode() & 0o7777 != SOCKET_MODE
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "IPC endpoint must be a private Unix socket owned by the current user",
        ));
    }
    Ok(())
}

fn current_uid() -> io::Result<u32> {
    Ok(std::fs::metadata("/proc/self")?.uid())
}
