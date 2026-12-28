#[cfg(all(windows, target_arch = "x86_64"))]
pub mod brand;
pub mod calibration;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod credentials;
#[cfg(all(windows, target_arch = "x86_64"))]
mod download;
pub mod i18n;
pub mod ime;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod local_d1;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod misconversions;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod osc_query;
pub mod output;
pub mod release_notes;
pub mod settings;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod steamvr;
#[cfg(not(all(windows, target_arch = "x86_64")))]
pub mod steamvr {
    pub mod lifecycle;
}
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod system_one;
pub mod theme;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod update;
