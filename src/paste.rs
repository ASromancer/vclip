//! Auto-paste: press Shift+Insert in the focused app through the RemoteDesktop portal.
//!
//! Wayland apps cannot inject keys into other windows; the portal is the sanctioned way.
//! GNOME asks once ("Allow remote interaction"); the restore token saved here skips the
//! dialog afterwards. Shift+Insert pastes CLIPBOARD in GTK/Qt/browsers and PRIMARY in
//! terminals; the daemon sets both, so one key combo works everywhere (Copyous does the same).

use ashpd::desktop::PersistMode;
use ashpd::desktop::remote_desktop::{DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions};

const SHIFT_L: i32 = 0xffe1;
const INSERT: i32 = 0xff63;

fn token_path() -> std::path::PathBuf {
    crate::store::data_dir().join("portal-token")
}

pub fn shift_insert() -> Result<(), Box<dyn std::error::Error>> {
    pollster::block_on(async {
        let rd = RemoteDesktop::new().await?;
        let session = rd.create_session(Default::default()).await?;
        let token = std::fs::read_to_string(token_path()).ok();
        rd.select_devices(
            &session,
            SelectDevicesOptions::default()
                .set_devices(DeviceType::KEYBOARD)
                .set_persist_mode(PersistMode::ExplicitlyRevoked)
                .set_restore_token(token.as_deref()),
        )
        .await?
        .response()?;
        let started = rd
            .start(&session, None, Default::default())
            .await?
            .response()?;
        if let Some(t) = started.restore_token() {
            let _ = crate::store::write_private(&token_path(), t.as_bytes());
        }
        for (key, state) in [
            (SHIFT_L, KeyState::Pressed),
            (INSERT, KeyState::Pressed),
            (INSERT, KeyState::Released),
            (SHIFT_L, KeyState::Released),
        ] {
            rd.notify_keyboard_keysym(&session, key, state, Default::default())
                .await?;
        }
        session.close().await?;
        Ok(())
    })
}
