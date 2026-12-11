use super::Service;
use crate::hollywood::starlet::lle::modules::sdio::wifi::network::SERVER_ADDRESS;
use std::io::{self, Cursor, ErrorKind, Read, Write};
use std::net::SocketAddrV4;

pub(super) const HOST: &str = "conntest.nintendowifi.net";
pub(super) const ADDRESS: SocketAddrV4 = SocketAddrV4::new(SERVER_ADDRESS, 80);

const BODY: &str =
    r##"<html><head><title>HTML Page</title></head><body bgcolor="#FFFFFF">This is test.html page</body></html>"##;
const HEADER_END: &[u8] = b"\r\n\r\n";

#[derive(Default)]
pub(super) struct ConnectionTest {
    request: Vec<u8>,
    response: Option<Cursor<Vec<u8>>>,
}

impl ConnectionTest {
    fn response() -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\n\
             Content-Type: text/html\r\n\
             Content-Length: {}\r\n\
             X-Organization: Nintendo\r\n\
             Connection: close\r\n\
             \r\n\
             {BODY}",
            BODY.len(),
        )
        .into_bytes()
    }
}

impl Write for ConnectionTest {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.request.extend_from_slice(bytes);

        let complete = self
            .request
            .windows(HEADER_END.len())
            .any(|window| window == HEADER_END);

        if self.response.is_none() && complete {
            tracing::debug!(request = %String::from_utf8_lossy(&self.request), "Wi-Fi connection test request");
            self.response = Some(Cursor::new(Self::response()));
        }

        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for ConnectionTest {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match &mut self.response {
            Some(response) => response.read(buffer),
            None => Err(ErrorKind::WouldBlock.into()),
        }
    }
}

impl Service for ConnectionTest {
    fn shutdown_write(&mut self) -> io::Result<()> {
        Ok(())
    }
}
