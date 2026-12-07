// SPDX-License-Identifier: MIT
//! OneiOS display.sock (XHD) protocol client: connects over AF_UNIX SOCK_SEQPACKET,
//! sends XHDP panel info, receives XHD1 hello + memfd, and handles XHDF flush messages.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub const FORMAT_BGRX8: u32 = 0x42475241; // 'BGRA'
pub const FORMAT_RGBA16F: u32 = 0x52476841; // 'RGhA'
pub const MAX_SIDE: u32 = 16384;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XhdMessage {
    pub magic: [u8; 4],
    pub a: u32,
    pub b: u32,
    pub c: u32,
    pub d: u32,
}

impl XhdMessage {
    pub const BYTES: usize = 20;

    pub const fn new(magic: [u8; 4], a: u32, b: u32, c: u32, d: u32) -> Self {
        Self { magic, a, b, c, d }
    }

    pub fn to_bytes(&self) -> [u8; Self::BYTES] {
        let mut out = [0u8; Self::BYTES];
        out[0..4].copy_from_slice(&self.magic);
        out[4..8].copy_from_slice(&self.a.to_le_bytes());
        out[8..12].copy_from_slice(&self.b.to_le_bytes());
        out[12..16].copy_from_slice(&self.c.to_le_bytes());
        out[16..20].copy_from_slice(&self.d.to_le_bytes());
        out
    }

    pub fn parse(packet: &[u8]) -> Option<Self> {
        let p: &[u8; Self::BYTES] = packet.try_into().ok()?;
        Some(Self {
            magic: [p[0], p[1], p[2], p[3]],
            a: u32::from_le_bytes([p[4], p[5], p[6], p[7]]),
            b: u32::from_le_bytes([p[8], p[9], p[10], p[11]]),
            c: u32::from_le_bytes([p[12], p[13], p[14], p[15]]),
            d: u32::from_le_bytes([p[16], p[17], p[18], p[19]]),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hello {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: u32,
}

pub fn check_hello(msg: XhdMessage, memfd_size: usize) -> io::Result<Hello> {
    if msg.magic != *b"XHD1" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "expected XHD1 hello"));
    }
    let (width, height, stride, format) = (msg.a, msg.b, msg.c, msg.d);
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid dimensions"));
    }
    let bpp = match format {
        FORMAT_BGRX8 => 4u32,
        FORMAT_RGBA16F => 8u32,
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "unsupported pixel format")),
    };
    if stride < width * bpp || stride > MAX_SIDE * 8 || (stride as u64) * (height as u64) > memfd_size as u64 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid stride or memfd size"));
    }
    Ok(Hello {
        width,
        height,
        stride,
        format,
    })
}

pub fn connect_seqpacket(path: &Path) -> io::Result<OwnedFd> {
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "interior NUL in socket path"))?;
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };

    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let bytes = c_path.as_bytes_with_nul();
    if bytes.len() > addr.sun_path.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "socket path too long"));
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr() as *const libc::c_char, addr.sun_path.as_mut_ptr(), bytes.len());
    }
    let len = (std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len()) as libc::socklen_t;
    let rc = unsafe { libc::connect(owned.as_raw_fd(), &addr as *const libc::sockaddr_un as *const libc::sockaddr, len) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(owned)
}

pub fn send_msg(fd: RawFd, msg: XhdMessage) -> io::Result<()> {
    let bytes = msg.to_bytes();
    let rc = unsafe { libc::send(fd, bytes.as_ptr() as *const libc::c_void, bytes.len(), libc::MSG_NOSIGNAL) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn recv_msg_with_fds(fd: RawFd, nonblocking: bool) -> io::Result<Option<(XhdMessage, Vec<OwnedFd>)>> {
    let mut buf = [0u8; 64];
    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr() as *mut libc::c_void,
        iov_len: buf.len(),
    };
    let mut cmsg_buf = [0u8; 64];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.as_mut_ptr() as *mut libc::c_void;
    msg.msg_controllen = cmsg_buf.len() as _;

    let flags = libc::MSG_CMSG_CLOEXEC | if nonblocking { libc::MSG_DONTWAIT } else { 0 };
    let n = unsafe { libc::recvmsg(fd, &mut msg, flags) };
    if n < 0 {
        let err = io::Error::last_os_error();
        if nonblocking && err.kind() == io::ErrorKind::WouldBlock {
            return Ok(None);
        }
        return Err(err);
    }
    if n == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "display.sock closed"));
    }

    let mut fds = Vec::new();
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let data_ptr = libc::CMSG_DATA(cmsg);
                let data_len = (*cmsg).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                let count = data_len / std::mem::size_of::<RawFd>();
                let raw_fds = std::slice::from_raw_parts(data_ptr as *const RawFd, count);
                for &rfd in raw_fds {
                    if rfd >= 0 {
                        fds.push(OwnedFd::from_raw_fd(rfd));
                    }
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }

    let parsed = XhdMessage::parse(&buf[..n as usize])
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "short XHD packet"))?;
    Ok(Some((parsed, fds)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xhd_message_roundtrip_and_hello() {
        let m = XhdMessage::new(*b"XHDP", 1524, 1016, 120, 0);
        let b = m.to_bytes();
        assert_eq!(XhdMessage::parse(&b), Some(m));

        let hello_msg = XhdMessage::new(*b"XHD1", 1524, 1016, 1524 * 4, FORMAT_BGRX8);
        let h = check_hello(hello_msg, 1524 * 1016 * 4).unwrap();
        assert_eq!(h.width, 1524);
        assert_eq!(h.height, 1016);
        assert!(check_hello(hello_msg, 100).is_err());
    }
}
