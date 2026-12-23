use std::net::{IpAddr, SocketAddr};

use socket2::{SockAddr, Socket};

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
        if sock.domain().unwrap_or(socket2::Domain::IPV4) == socket2::Domain::IPV4 {
            sock.set_tos_v4(tos as u32)?;
        }
    }
    if let Some(src) = &e.source {
        let ip: IpAddr = src.parse().map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("bad source address {src}")))?;
        let sa = SocketAddr::new(ip, 0);
        sock.bind(&SockAddr::from(sa))?;
    }
    Ok(())
}
