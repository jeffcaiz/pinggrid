use std::ffi::{CStr, CString};
use std::io;
use std::net::{SocketAddr, TcpStream};
use std::os::fd::AsRawFd;
use std::os::raw::{c_char, c_int};
use std::time::Duration;

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

use crate::config::Egress;
use crate::egress;

enum PgTls {}

extern "C" {
    fn pg_tls_connect(
        fd: i32,
        host: *const c_char,
        ca: *const u8,
        ca_len: usize,
        insecure: c_int,
        err: *mut c_char,
        err_len: usize,
    ) -> *mut PgTls;
    fn pg_tls_write(t: *mut PgTls, buf: *const u8, len: usize) -> c_int;
    fn pg_tls_read(t: *mut PgTls, buf: *mut u8, len: usize) -> c_int;
    fn pg_tls_close(t: *mut PgTls);
}

const ERR_PEER_CLOSE_NOTIFY: i32 = -0x7880;

pub struct TlsConn {
    raw: *mut PgTls,
}

impl TlsConn {
    pub fn connect(tcp: &TcpStream, host: &str, ca: &[u8], insecure: bool) -> Result<Self, String> {
        let host_c = CString::new(host).map_err(|_| "hostname contains NUL".to_string())?;
        let mut err = [0 as c_char; 200];
        let raw = unsafe {
            pg_tls_connect(
                tcp.as_raw_fd(),
                host_c.as_ptr(),
                ca.as_ptr(),
                ca.len(),
                insecure as c_int,
                err.as_mut_ptr(),
                err.len(),
            )
        };
        if raw.is_null() {
            let msg = unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned();
            return Err(msg);
        }
        Ok(Self { raw })
    }

    pub fn write_all(&self, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let n = unsafe { pg_tls_write(self.raw, buf.as_ptr(), buf.len()) };
            if n <= 0 {
                return Err(io::Error::other(format!("mbedtls write {n}")));
            }
            buf = &buf[n as usize..];
        }
        Ok(())
    }

    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let n = unsafe { pg_tls_read(self.raw, buf.as_mut_ptr(), buf.len()) };
        if n > 0 {
            Ok(n as usize)
        } else if n == 0 || n == ERR_PEER_CLOSE_NOTIFY {
            Ok(0)
        } else {
            Err(io::Error::other(format!("mbedtls read {n}")))
        }
    }
}

impl Drop for TlsConn {
    fn drop(&mut self) {
        unsafe { pg_tls_close(self.raw) };
    }
}

// Owns the TCP socket for as long as the TLS session lives. `tls` is declared
// first so it is dropped (and sends close_notify) before the socket closes.
pub struct TlsStream {
    tls: TlsConn,
    _tcp: TcpStream,
}

pub fn connect(
    dest: SocketAddr,
    host: &str,
    egress: &Egress,
    timeout: Duration,
    ca: &[u8],
    insecure: bool,
) -> Result<TlsStream, String> {
    let domain = if dest.is_ipv4() { Domain::IPV4 } else { Domain::IPV6 };
    let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP)).map_err(|e| format!("socket {e}"))?;
    egress::apply(&sock, egress).map_err(|e| format!("egress {e}"))?;
    sock.connect_timeout(&SockAddr::from(dest), timeout)
        .map_err(|e| format!("connect {dest}: {e}"))?;
    sock.set_read_timeout(Some(timeout)).map_err(|e| format!("set_read_timeout {e}"))?;
    sock.set_write_timeout(Some(timeout)).map_err(|e| format!("set_write_timeout {e}"))?;
    let tcp = TcpStream::from(sock);
    let tls = TlsConn::connect(&tcp, host, ca, insecure)?;
    Ok(TlsStream { tls, _tcp: tcp })
}

impl TlsStream {
    pub fn write_all(&self, buf: &[u8]) -> io::Result<()> {
        self.tls.write_all(buf)
    }
    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.tls.read(buf)
    }
}
