//! D-Bus, as far as the app needs it: messages over a socket of its own.

use crossbeam_channel::{Receiver, unbounded};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use zbus::message::{Message, PrimaryHeader};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// A connection to a D-Bus bus. Its messages arrive on a thread of their
/// own, which ends with it.
pub struct Bus {
    stream: UnixStream,
    pub messages: Receiver<Message>,
}

impl Bus {
    pub fn connect(mut stream: UnixStream) -> Result<Bus> {
        let mut reader = BufReader::new(stream.try_clone()?);
        // SAFETY: getuid only reads the process's user.
        let uid = unsafe { libc::getuid() }.to_string();
        let uid: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
        write!(stream, "\0AUTH EXTERNAL {uid}\r\n")?;
        let mut answer = String::new();
        reader.read_line(&mut answer)?;
        if !answer.starts_with("OK ") {
            return Err(format!("the bus refused: {}", answer.trim()).into());
        }
        write!(stream, "BEGIN\r\n")?;
        let (tx, messages) = unbounded();
        std::thread::Builder::new()
            .name("fp-bus".into())
            .spawn(move || {
                while let Ok(message) = read_message(&mut reader) {
                    if tx.send(message).is_err() {
                        break;
                    }
                }
            })?;
        let bus = Bus { stream, messages };
        let hello = Message::method_call("/org/freedesktop/DBus", "Hello")
            .destination("org.freedesktop.DBus")
            .interface("org.freedesktop.DBus")
            .build(&())?;
        bus.send(&hello)?;
        Ok(bus)
    }

    pub fn send(&self, message: &Message) -> io::Result<()> {
        (&self.stream).write_all(message.data().bytes())
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

fn read_message(reader: &mut impl Read) -> Result<Message> {
    const START: usize = 16;
    let mut bytes = vec![0; START];
    reader.read_exact(&mut bytes)?;
    let (_, len) = PrimaryHeader::parse_with_len(&bytes)?;
    bytes.resize(len, 0);
    reader.read_exact(&mut bytes[START..])?;
    Ok(Message::from_parts(bytes, &mut Vec::new())?)
}
