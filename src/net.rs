//! Whether there's a way to the internet. The system says when its routes change, so nothing is asked of the network and
//! nothing is looked at in between.
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::OnceLock;

static ON: AtomicBool = AtomicBool::new(true);
static CHANGED: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

pub fn online() -> bool {
    ON.load(Relaxed)
}

/// Pointing a socket somewhere sends nothing, and fails at once when no route goes there.
fn route() -> bool {
    if cfg!(feature = "script") && std::env::var_os("DECK_OFFLINE").is_some() {
        return false;
    }
    let to = |from: &str, to: &str| UdpSocket::bind(from).and_then(|s| s.connect(to)).is_ok();
    to("0.0.0.0:0", "1.1.1.1:53") || to("[::]:0", "[2606:4700:4700::1111]:53")
}

fn look() {
    let on = route();
    if ON.swap(on, Relaxed) != on {
        if let Some(changed) = CHANGED.get() {
            changed();
        }
    }
}

/// Finds out for the first time.
pub fn begin() {
    ON.store(route(), Relaxed);
}

/// Calls `changed` whenever the answer does from here on.
pub fn watch(changed: impl Fn() + Send + Sync + 'static) {
    if CHANGED.set(Box::new(changed)).is_ok() {
        listen();
    }
}

#[cfg(windows)]
fn listen() {
    use windows_sys::Win32::NetworkManagement::IpHelper::{NotifyRouteChange2, MIB_IPFORWARD_ROW2, MIB_NOTIFICATION_TYPE};
    unsafe extern "system" fn moved(_: *const core::ffi::c_void, _: *const MIB_IPFORWARD_ROW2, _: MIB_NOTIFICATION_TYPE) {
        look();
    }
    let mut handle = std::ptr::null_mut();
    // SAFETY: `moved` needs nothing passed to it, and is called until Deck closes. 0 is both kinds of address.
    unsafe { NotifyRouteChange2(0, Some(moved), std::ptr::null(), 0, &mut handle) };
    look();
}

#[cfg(unix)]
fn listen() {
    std::thread::spawn(|| {
        // SAFETY: a socket that's only read from, into a buffer of the size given.
        unsafe {
            #[cfg(target_os = "macos")]
            let s = libc::socket(libc::PF_ROUTE, libc::SOCK_RAW, 0);
            #[cfg(not(target_os = "macos"))]
            let s = {
                let s = libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, libc::NETLINK_ROUTE);
                let mut at: libc::sockaddr_nl = std::mem::zeroed();
                at.nl_family = libc::AF_NETLINK as _;
                // Links, and the addresses and routes of both kinds.
                at.nl_groups = 0x1 | 0x10 | 0x40 | 0x100 | 0x400;
                libc::bind(s, (&raw const at).cast(), size_of_val(&at) as _);
                s
            };
            look();
            let mut buf = [0u8; 8192];
            loop {
                let n = libc::read(s, buf.as_mut_ptr().cast(), buf.len());
                // One that's full of news still has some; any other trouble won't pass.
                if n <= 0 && !matches!(std::io::Error::last_os_error().raw_os_error(), Some(libc::ENOBUFS | libc::EINTR)) {
                    return;
                }
                look();
            }
        }
    });
}
