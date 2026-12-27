use std::{
    env, io,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::Ordering::Relaxed,
        mpsc::{Receiver, TryRecvError, channel},
    },
    thread,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use eframe::egui::{Context, RichText, Ui};
use tempfile::TempDir;
use windows_sys::{
    Win32::{
        System::Threading::CREATE_NO_WINDOW,
        UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
    },
    core::w,
};

use crate::{
    download::{Progress, fetch, file_sha256},
    i18n::{self, Lang, tr, tr_args},
    release::{
        self, Build, LATEST, MANIFEST_LIMIT, RELEASE_LIMIT, SIDECAR_LIMIT, parse_manifest,
        parse_release, verify_sha256,
    },
    settings::Settings,
    system_one::Client,
};

pub const VERSION_LABEL: &str = concat!("v", env!("CARGO_PKG_VERSION"));
const MIGRATION_CHECKSUM: &str = "vime-migration.msi.sha256";
const MIGRATION_INSTALLER: &str = "vime-migration.msi";

#[derive(Default)]
pub struct Update {
    state: State,
    worker: Option<Receiver<io::Result<State>>>,
    progress: Arc<Progress>,
    shown: u64,
    restart: bool,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Checking,
    Preparing(String, u64),
    Current,
    NoRelease,
    Ready(Staged),
    Failed(io::Error),
}

pub enum Action {
    Check,
    Restart,
}

impl Update {
    pub fn check(&mut self, context: &Context) {
        if self.worker.is_some() || matches!(self.state, State::Ready(_)) {
            return;
        }
        let context = context.clone();
        let (sender, worker) = channel();
        self.progress = Arc::default();
        self.shown = 0;
        let progress = Arc::clone(&self.progress);
        let started = thread::Builder::new()
            .name("vime-update".into())
            .spawn(move || {
                let result = prepare_update(&progress, |package| {
                    let _ = sender.send(Ok(State::Preparing(package.label.clone(), package.size)));
                    context.request_repaint();
                });
                let _ = sender.send(result);
                context.request_repaint();
            });
        match started {
            Ok(_) => {
                self.worker = Some(worker);
                self.state = State::Checking;
            }
            Err(error) => self.state = State::Failed(error),
        }
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Some(worker) = &self.worker {
            let state = match worker.try_recv() {
                Ok(result) => result.unwrap_or_else(State::Failed),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => State::Failed(io::ErrorKind::Interrupted.into()),
            };
            if !matches!(state, State::Preparing(..)) {
                self.worker = None;
            }
            self.state = state;
            changed = true;
        }
        if let State::Preparing(_, total) = self.state {
            let percent = self.progress.received.load(Relaxed) * 100 / total.max(1);
            if percent != self.shown {
                self.shown = percent;
                changed = true;
            }
        }
        changed
    }

    pub fn restart(&mut self, context: &Context) {
        if matches!(self.state, State::Ready(_)) {
            self.restart = true;
            context.send_viewport_cmd(eframe::egui::ViewportCommand::Close);
        }
    }

    pub fn apply_on_exit(&mut self) {
        self.poll();
        if let State::Ready(staged) = std::mem::take(&mut self.state)
            && let Err(error) = staged.launch(self.restart)
        {
            show_install_error(&error);
        }
    }

    pub fn progress(&self) -> Option<(u64, u64)> {
        match self.state {
            State::Preparing(_, total) => {
                Some((self.progress.received.load(Relaxed).min(total), total))
            }
            _ => None,
        }
    }

    pub fn show(&self, ui: &mut Ui) -> Option<Action> {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(tr("アップデート")).strong());
            ui.label(RichText::new(format!("v{}", Build::current().label())).weak());
        });
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            if matches!(self.state, State::Ready(_)) {
                if ui.button(tr("再起動して更新")).clicked() {
                    action = Some(Action::Restart);
                }
            } else if ui
                .add_enabled(
                    self.worker.is_none(),
                    eframe::egui::Button::new(tr("アップデートを確認")),
                )
                .clicked()
            {
                action = Some(Action::Check);
            }
            let status = match &self.state {
                State::Idle => return,
                State::Checking => tr("アップデートを確認中…").into(),
                State::Preparing(label, _) => tr_args("v{0} をダウンロード中…", &[label]),
                State::Current => tr("最新バージョンです").into(),
                State::NoRelease => tr("公開済みの安定版はありません").into(),
                State::Ready(staged) => tr_args("終了時に v{0} に更新します", &[&staged.label]),
                State::Failed(error) => tr_args(
                    "アップデートを準備できませんでした ({0})",
                    &[&error.to_string()],
                ),
            };
            let label = RichText::new(status);
            ui.label(if matches!(self.state, State::Failed(_)) {
                label.color(ui.visuals().error_fg_color)
            } else {
                label.weak()
            });
        });
        action
    }
}

fn read_response(url: &str, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    Client::download(url, |chunk| {
        if bytes.len() + chunk.len() > limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
        bytes.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(bytes)
}

fn prepare_update(
    progress: &Progress,
    preparing: impl FnOnce(&release::Package),
) -> io::Result<State> {
    let response = match read_response(LATEST, RELEASE_LIMIT) {
        Ok(response) => response,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(State::NoRelease),
        Err(error) => return Err(error),
    };
    let release = parse_release(&response)?;
    if !release.is_stable() {
        return Ok(State::NoRelease);
    }
    let manifest = release
        .manifest_url()
        .map(|url| parse_manifest(&read_response(&url, MANIFEST_LIMIT)?))
        .transpose()?;
    let Some(package) = release.package(manifest.as_ref(), &Build::current())? else {
        return Ok(State::Current);
    };
    preparing(&package);
    let sidecar = package
        .sidecar
        .as_deref()
        .map(|url| read_response(url, SIDECAR_LIMIT))
        .transpose()?;
    let checksum = package.expected_sha256(sidecar.as_deref())?;
    let staging = tempfile::Builder::new().prefix("vime-update-").tempdir()?;
    let file = fetch(
        &package.url,
        package.size,
        &checksum,
        staging.path(),
        progress,
    )?;
    let installer = staging.path().join(&package.name);
    file.persist(&installer)?;
    Ok(State::Ready(Staged {
        label: package.label,
        installer,
        staging,
        checksum,
    }))
}

fn system_tool(name: &str) -> io::Result<PathBuf> {
    Ok(
        PathBuf::from(env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?)
            .join("System32")
            .join(name),
    )
}

struct Staged {
    label: String,
    installer: PathBuf,
    staging: TempDir,
    checksum: String,
}

impl Staged {
    fn verify(&self) -> io::Result<()> {
        verify_sha256(&file_sha256(&self.installer)?, Some(&self.checksum))
    }

    fn launch(self, restart: bool) -> io::Result<()> {
        self.verify()?;
        installer(restart)?
            .env("VIME_UPDATE_STAGING", self.staging.path())
            .env("VIME_UPDATE_MSI", &self.installer)
            .env("VIME_UPDATE_CHECKSUM", &self.checksum)
            .env("VIME_UPDATE_CURRENT_EXE", env::current_exe()?)
            .spawn()?;
        let _ = self.staging.keep();
        Ok(())
    }
}

pub fn launch_migration() -> bool {
    if env::args_os().any(|arg| arg == "--skip-msi-migration") {
        return false;
    }
    let Ok(executable) = env::current_exe() else {
        return false;
    };
    let Some(directory) = executable.parent() else {
        return false;
    };
    if !directory.join(MIGRATION_CHECKSUM).is_file() {
        return false;
    }
    i18n::set_language(
        Settings::directory()
            .and_then(|directory| Settings::load(&directory))
            .map_or_else(|_| Lang::system(), |settings| settings.language),
    );
    let launch = || -> io::Result<()> {
        if std::fs::symlink_metadata(&executable)?
            .file_type()
            .is_symlink()
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let checksum = file_sha256(&executable)?;
        let installed = Settings::directory()?
            .with_file_name("Programs")
            .join("ViME/vime.exe");
        // Compare resolved paths in case the ZIP was extracted into the MSI
        // destination and the user starts it through a linked directory.
        let resolved = executable.canonicalize()?;
        let in_place = installed.canonicalize().is_ok_and(|path| path == resolved);
        installer(true)?
            .env("VIME_UPDATE_LEGACY_EXE", &executable)
            .env("VIME_UPDATE_LEGACY_HASH", checksum)
            .env("VIME_UPDATE_IN_PLACE", if in_place { "1" } else { "0" })
            .env(
                "VIME_UPDATE_STEAMVR",
                if env::args_os().any(|arg| arg == crate::steamvr::LAUNCH_ARGUMENT) {
                    "1"
                } else {
                    "0"
                },
            )
            .env(
                "VIME_UPDATE_MSI",
                executable.with_file_name(MIGRATION_INSTALLER),
            )
            .env(
                "VIME_UPDATE_SIDECAR",
                executable.with_file_name(MIGRATION_CHECKSUM),
            )
            .spawn()?;
        Ok(())
    };
    match launch() {
        Ok(()) => true,
        Err(error) => {
            show_install_error(&error);
            false
        }
    }
}

fn installer(restart: bool) -> io::Result<Command> {
    // Paths travel through environment values to preserve Unicode and quoting.
    let script: Vec<_> = include_str!("update/install.ps1")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut helper = Command::new(system_tool("WindowsPowerShell/v1.0/powershell.exe")?);
    helper
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-NonInteractive", "-STA", "-EncodedCommand"])
        .arg(STANDARD.encode(script))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env("VIME_UPDATE_PID", std::process::id().to_string())
        .env("VIME_UPDATE_RESTART", if restart { "1" } else { "0" })
        .env(
            "VIME_UPDATE_FAILED",
            tr("アップデートを適用できませんでした"),
        );
    for name in [
        "STAGING",
        "CHECKSUM",
        "LEGACY_EXE",
        "LEGACY_HASH",
        "STEAMVR",
        "SIDECAR",
        "IN_PLACE",
        "CURRENT_EXE",
    ] {
        helper.env_remove(format!("VIME_UPDATE_{name}"));
    }
    Ok(helper)
}

fn show_install_error(error: &io::Error) {
    let message = tr_args(
        "アップデートを適用できませんでした ({0})",
        &[&error.to_string()],
    );
    let wide: Vec<u16> = message.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            wide.as_ptr(),
            w!("ViME"),
            MB_OK | MB_ICONERROR,
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_to_launch_a_modified_installer() {
        let staging = tempfile::tempdir().unwrap();
        let installer = staging.path().join("vime.msi");
        std::fs::write(&installer, b"abc").unwrap();
        let staged = Staged {
            label: "1.2.0".into(),
            installer,
            staging,
            checksum: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
        };
        assert!(staged.verify().is_ok());
        std::fs::write(&staged.installer, b"abd").unwrap();
        assert!(staged.verify().is_err());
        assert!(staged.launch(false).is_err());
    }
}
