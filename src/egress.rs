use std::net::{IpAddr, SocketAddr};
use std::os::fd::AsRawFd;

use socket2::{Domain, SockAddr, Socket};

use crate::config::Egress;

pub fn apply(sock: &Socket, e: &Egress) -> std::io::Result<()> {
    if let Some(dev) = &e.device {
        sock.bind_device(Some(dev.as_bytes()))?;
    }
    if let Some(mark) = e.mark {
        sock.set_mark(mark)?;
    }
    let tos = e.tos.or_else(|| e.dscp.map(|d| d << 2));
    if let Some(tos) = tos {
        match sock.domain().unwrap_or(Domain::IPV4) {
            Domain::IPV4 => {
                sock.set_tos_v4(tos as u32)?;
            }
            Domain::IPV6 => {
                let val = tos as libc::c_int;
                let rc = unsafe {
                    libc::setsockopt(
                        sock.as_raw_fd(),
                        libc::IPPROTO_IPV6,
                        libc::IPV6_TCLASS,
                        &val as *const _ as *const libc::c_void,
                        std::mem::size_of_val(&val) as libc::socklen_t,
                    )
                };
                if rc != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            _ => {}
        }
    }
    if let Some(src) = &e.source {
        let ip: IpAddr = src.parse().map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("bad source address {src}")))?;
        let sa = SocketAddr::new(ip, 0);
        sock.bind(&SockAddr::from(sa))?;
    }
    Ok(())
}
