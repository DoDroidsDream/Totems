//! Tells the home network that this PC has Phone Sync on: a DNS-SD service
//! (`_totems._tcp`) announced by Windows' own mDNS responder, so that a phone
//! finds the PC by its name and id, not by an address that changes.
//!
//! The server (`core/src/sync/server.rs`) knows nothing of this and works
//! without it: a phone can also be given the PC's address by hand.

/// The service's name on the network, from the PC's: one DNS label, so no
/// dots, and no more than 63 bytes.
fn label(name: &str) -> String {
    let mut label: String = name.chars().map(|c| if c == '.' || c.is_control() { '-' } else { c }).collect();
    while label.len() > 63 {
        label.pop();
    }
    if label.trim().is_empty() { "Totems".into() } else { label }
}

#[cfg(windows)]
mod imp {
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    use windows_sys::Win32::Foundation::DNS_REQUEST_PENDING;
    use windows_sys::Win32::NetworkManagement::Dns::{
        DNS_QUERY_REQUEST_VERSION1, DNS_SERVICE_INSTANCE, DNS_SERVICE_REGISTER_REQUEST, DnsServiceConstructInstance, DnsServiceDeRegister, DnsServiceFreeInstance, DnsServiceRegister,
    };

    /// The service, announced for as long as this lives (and at most as long
    /// as Totems runs: Windows takes it back when the process ends).
    pub struct Advert {
        request: *mut DNS_SERVICE_REGISTER_REQUEST,
    }

    /// What Windows last reported: 0 for done, an error code, or `PENDING`.
    static STATUS: AtomicU32 = AtomicU32::new(PENDING);
    const PENDING: u32 = u32::MAX;

    /// Windows reports how registering (and later taking it back) went, with
    /// a copy of the service that is ours to free.
    unsafe extern "system" fn done(status: u32, _context: *const core::ffi::c_void, instance: *const DNS_SERVICE_INSTANCE) {
        STATUS.store(status, Relaxed);
        if !instance.is_null() {
            unsafe { DnsServiceFreeInstance(instance) };
        }
    }

    impl Advert {
        /// `name`: this PC's. `id`: this copy of Totems. `port`: where the
        /// sync server listens.
        pub fn start(name: &str, id: &str, port: u16) -> Result<Advert, String> {
            let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
            let service = wide(&format!("{}.{}.local", super::label(name), totems_core::sync::SERVICE));
            // The name Windows answers to itself, so no address need be given.
            let host = wide(&format!("{}.local", super::label(&totems_core::sync::host_name())));
            let (keys, values) = ([wide("v"), wide("name"), wide("id")], [wide("1"), wide(name), wide(id)]);
            let (keys, values) = (keys.each_ref().map(|k| k.as_ptr()), values.each_ref().map(|v| v.as_ptr()));
            // SAFETY: every string is NUL-ended and outlives the call, which copies them.
            let instance = unsafe { DnsServiceConstructInstance(service.as_ptr(), host.as_ptr(), null(), null(), port, 0, 0, keys.len() as u32, keys.as_ptr(), values.as_ptr()) };
            if instance.is_null() {
                return Err("Windows couldn't describe the service".into());
            }
            let request = Box::into_raw(Box::new(DNS_SERVICE_REGISTER_REQUEST {
                Version: DNS_QUERY_REQUEST_VERSION1,
                InterfaceIndex: 0, // every network
                pServiceInstance: instance,
                pRegisterCompletionCallback: Some(done),
                pQueryContext: null_mut(),
                hCredentials: null_mut(),
                unicastEnabled: 0, // mDNS
            }));
            STATUS.store(PENDING, Relaxed);
            // SAFETY: `request` and `instance` stay where they are until `drop`, and past it.
            let status = unsafe { DnsServiceRegister(request, null_mut()) };
            if status != DNS_REQUEST_PENDING as u32 {
                // SAFETY: Windows took neither; both are still only ours.
                unsafe {
                    DnsServiceFreeInstance(instance);
                    drop(Box::from_raw(request));
                }
                return Err(format!("Windows wouldn't announce the service (error {status})"));
            }
            Ok(Advert { request })
        }

        /// Whether the network has been told: None while Windows is at it,
        /// then nothing wrong, or its error code. For the Phone Sync window.
        #[allow(dead_code)]
        pub fn told(&self) -> Option<Result<(), u32>> {
            match STATUS.load(Relaxed) {
                PENDING => None,
                0 => Some(Ok(())),
                error => Some(Err(error)),
            }
        }
    }

    impl Drop for Advert {
        fn drop(&mut self) {
            // SAFETY: the request is the one the service was registered with.
            // Taking it back is finished later, on a thread of Windows', and
            // nothing says when it stops reading the request: the request and
            // its service (a few hundred bytes) are left to it, never freed.
            unsafe { DnsServiceDeRegister(self.request, null_mut()) };
        }
    }

    // SAFETY: the pointer is only passed back to Windows, from any thread.
    unsafe impl Send for Advert {}
}

#[cfg(not(windows))]
mod imp {
    pub struct Advert;

    impl Advert {
        pub fn start(_name: &str, _id: &str, _port: u16) -> Result<Advert, String> {
            Err("Announcing the PC on the network is only built for Windows".into())
        }

        #[allow(dead_code)]
        pub fn told(&self) -> Option<Result<(), u32>> {
            None
        }
    }
}

pub use imp::Advert;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pcs_name_is_one_label() {
        assert_eq!(label("STUDIO-PC"), "STUDIO-PC");
        assert_eq!(label("studio.lan"), "studio-lan");
        assert_eq!(label(""), "Totems");
        assert!(label(&"é".repeat(40)).len() <= 63);
    }

    /// Announces a service for a few seconds, for a look from another
    /// machine (`dns-sd -B _totems._tcp` on a Mac). Not a test of anything
    /// by itself: `cargo test --release announce -- --ignored --nocapture`.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn announce_for_a_look() {
        let secs: u64 = std::env::var("TOTEMS_ANNOUNCE_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(20);
        let began = std::time::Instant::now();
        let advert = Advert::start(&totems_core::sync::host_name(), "0123456789abcdef0123456789abcdef", 47816).unwrap();
        println!("asked in {:?}", began.elapsed());
        while advert.told().is_none() && began.elapsed().as_secs() < 10 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        println!("told: {:?} after {:?}; announced for {secs} s", advert.told(), began.elapsed());
        std::thread::sleep(std::time::Duration::from_secs(secs));
        drop(advert);
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}
