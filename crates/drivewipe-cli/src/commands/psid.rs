use std::path::Path;

use anyhow::{Context, Result, bail};

use drivewipe_core::drive::create_enumerator;
use drivewipe_core::wipe::crypto_erase;

use crate::confirm;

/// Execute `drivewipe psid-revert`.
///
/// A PSID revert is the way back for a self-encrypting drive whose owner
/// password is unknown: the drive regenerates its encryption key, so every
/// byte on it becomes unreadable, and returns to its factory state. It is a
/// recovery step, not a certified wipe; no report is written, and the user is
/// pointed at a verified wipe to run next.
pub async fn run(device: &str, psid: Option<&str>, force: bool, yes_i_know: bool) -> Result<()> {
    if force && !yes_i_know {
        bail!(
            "--force requires --yes-i-know-what-im-doing to confirm \
             you understand the consequences"
        );
    }
    crypto_erase::psid_revert_supported().map_err(|e| anyhow::anyhow!("{e}"))?;

    let drive = create_enumerator()
        .inspect(Path::new(device))
        .await
        .with_context(|| format!("Failed to inspect device {device}"))?;
    if drive.is_boot_drive {
        bail!(
            "Refusing to revert boot/system drive {}. Remove the drive from the running \
             system first.",
            drive.path.display()
        );
    }
    match crypto_erase::discover(&drive.path) {
        Some(d) if d.opal => {}
        Some(_) => bail!(
            "{device} answered TCG discovery but is not an Opal drive, so it has no PSID \
             revert. Nothing was sent to the drive."
        ),
        None => bail!(
            "{device} did not answer TCG Opal discovery, so it is not a self-encrypting \
             drive DriveWipe can revert. Nothing was sent to the drive."
        ),
    }

    let psid = match psid {
        Some(p) => p.to_string(),
        None => dialoguer::Input::<String>::new()
            .with_prompt("PSID (32 characters, printed on the drive label)")
            .interact_text()
            .context("Failed to read the PSID")?,
    };
    let psid = crypto_erase::check_psid(&psid).map_err(|e| anyhow::anyhow!("{e}"))?;

    if !force && !confirm::run_confirmation(&drive, "PSID revert (factory reset)")? {
        println!("PSID revert cancelled.");
        return Ok(());
    }

    crypto_erase::psid_revert(&drive.path, psid).map_err(|e| {
        anyhow::anyhow!("{e}. If the drive rejected the PSID, check it against the label.")
    })?;

    println!(
        "{} {} was reverted to its factory state; its encryption key was regenerated, \
         so its previous contents are unreadable.",
        console::style("done:").green().bold(),
        drive.path.display(),
    );
    println!(
        "  No report is written for a PSID revert. For a verified, signed certificate, \
         wipe the drive now, e.g. `drivewipe wipe -d {device} -m tcg-opal`."
    );
    Ok(())
}
