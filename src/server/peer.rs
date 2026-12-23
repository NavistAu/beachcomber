//! Unix socket peer credential extraction ([`PeerInfo`]).

use libbeachcomber::acl::PeerInfo;
use tokio::net::UnixStream;

/// Extract Unix peer credentials from a connected [`UnixStream`].
///
/// Returns `None` on unsupported platforms or if the OS credential lookup fails.
pub(crate) fn peer_info_from_stream(stream: &UnixStream) -> Option<PeerInfo> {
    #[cfg(target_os = "macos")]
    {
        peer_info_macos(stream)
    }
    #[cfg(target_os = "linux")]
    {
        peer_info_linux(stream)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = stream;
        None
    }
}

#[cfg(target_os = "macos")]
fn peer_info_macos(stream: &UnixStream) -> Option<PeerInfo> {
    use std::os::unix::io::AsRawFd;

    let fd = stream.as_raw_fd();

    // Try LOCAL_PEERCRED (`xucred`) first to obtain uid, primary gid, and supplementary groups.
    let (uid, gid, groups) = {
        let mut xu: libc::xucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::xucred>() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_LOCAL,
                libc::LOCAL_PEERCRED,
                (&mut xu as *mut libc::xucred).cast(),
                &mut len,
            )
        };
        if rc == 0
            && len as usize >= std::mem::size_of::<libc::xucred>()
            && xu.cr_version == libc::XUCRED_VERSION
        {
            let ngroups = usize::try_from(xu.cr_ngroups)
                .unwrap_or(0)
                .min(xu.cr_groups.len());
            let groups: Vec<u32> = xu.cr_groups[..ngroups].to_vec();
            let gid = groups
                .first()
                .copied()
                .or_else(|| stream.peer_cred().ok().map(|c| c.gid()))
                .unwrap_or(0);
            (xu.cr_uid, gid, groups)
        } else {
            let cred = stream.peer_cred().ok()?;
            (cred.uid(), cred.gid(), vec![cred.gid()])
        }
    };

    // Query peer PID via LOCAL_PEERPID, falling back to `stream.peer_cred()`.
    let pid_raw: libc::pid_t = {
        let mut pid: libc::pid_t = 0;
        let mut pid_len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                (&mut pid as *mut libc::pid_t).cast(),
                &mut pid_len,
            )
        };
        if rc == 0 && pid > 0 {
            pid
        } else {
            stream.peer_cred().ok().and_then(|c| c.pid()).unwrap_or(0)
        }
    };
    let pid = u32::try_from(pid_raw).unwrap_or(0);

    let process = (pid_raw > 0).then(|| process_name_macos(pid_raw)).flatten();

    Some(PeerInfo {
        uid,
        gid,
        groups,
        pid,
        process,
    })
}

#[cfg(target_os = "macos")]
fn process_name_macos(pid: libc::pid_t) -> Option<String> {
    let mut buf = [0u8; 64];
    let rc = unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if rc <= 0 {
        return None;
    }
    let end = buf
        .iter()
        .position(|&b| b == 0)
        .unwrap_or((rc as usize).min(buf.len()));
    let name = String::from_utf8_lossy(&buf[..end]).trim().to_string();
    (!name.is_empty()).then_some(name)
}

#[cfg(target_os = "linux")]
fn peer_info_linux(stream: &UnixStream) -> Option<PeerInfo> {
    let cred = stream.peer_cred().ok()?;
    let uid = cred.uid();
    let gid = cred.gid();
    let pid = cred.pid().and_then(|p| u32::try_from(p).ok()).unwrap_or(0);
    let process = (pid > 0)
        .then(|| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok())
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let groups = linux_peer_groups(pid, gid);
    Some(PeerInfo {
        uid,
        gid,
        groups,
        pid,
        process,
    })
}

#[cfg(target_os = "linux")]
fn linux_peer_groups(pid: u32, primary_gid: u32) -> Vec<u32> {
    if pid > 0
        && let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status"))
    {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Groups:") {
                let parsed: Vec<u32> = rest
                    .split_whitespace()
                    .filter_map(|tok| tok.parse::<u32>().ok())
                    .collect();
                if !parsed.is_empty() {
                    return parsed;
                }
            }
        }
    }
    vec![primary_gid]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn peer_info_extracts_current_process_credentials() {
        let (a, _b) = UnixStream::pair().unwrap();
        let info = peer_info_from_stream(&a).expect("peer info on unix socket pair");
        let expected_uid = unsafe { libc::getuid() };
        assert_eq!(info.uid, expected_uid);
        assert!(!info.groups.is_empty());
        // On a socketpair, macOS LOCAL_PEERPID may be 0 or current pid; on Linux SO_PEERCRED sets pid.
        #[cfg(target_os = "linux")]
        assert_eq!(info.pid, std::process::id());
    }
}
