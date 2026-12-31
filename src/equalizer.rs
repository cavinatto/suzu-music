//! Soloist's own equalizer. Its public commands do not offer it, but Soloist reads it from its
//! preferences when it starts, so a change only counts after a restart.

use std::{fs, io, path::Path};

/// From the lowest sound to the highest: 60, 150, 400, 1000, 2400 and 15000 Hz.
const BANDS: [&str; 6] = ["low_shelf", "low_peak", "low_mid_peak", "high_mid_peak", "high_peak", "high_shelf"];
const SWITCH: &str = "audio.equalizer_v2=";
/// In dB, from -12 to 12. All zeros is the equalizer off.
pub type Gains = [i32; BANDS.len()];

/// Writes the equalizer in Soloist's data folder, before it starts. Only the file of an account
/// counts, and it exists once the person pairs: Soloist empties the general one when it starts.
pub fn write(data: &Path, gains: &Gains) -> io::Result<()> {
    let accounts = fs::read_dir(data.join("settings/Users")).into_iter().flatten().flatten();
    for file in accounts.map(|a| a.path().join("prefs")).filter(|f| f.is_file()) {
        let old = fs::read_to_string(&file)?;
        let fresh = with_gains(&old, gains);
        if fresh != old {
            let temporary = file.with_extension("suzu-tmp");
            fs::write(&temporary, fresh)?;
            fs::rename(temporary, file)?;
        }
    }
    Ok(())
}

/// The rest of the file belongs to Soloist and stays as it is.
fn with_gains(old: &str, gains: &Gains) -> String {
    let ours = |line: &str| line.starts_with(SWITCH) || line.starts_with("audio.equalizer.");
    let mut fresh: String = old.lines().filter(|l| !ours(l)).flat_map(|l| [l, "\n"]).collect();
    if *gains != Gains::default() {
        fresh += &format!("{SWITCH}true\n");
        for (band, gain) in BANDS.iter().zip(gains) {
            // Soloist takes 12 dB as the largest number of 32 bits.
            fresh += &format!("audio.equalizer.{band}_gain_v2={}\n", i64::from(*gain) * i64::from(i32::MAX) / 12);
        }
    } else if old.lines().any(ours) {
        fresh += &format!("{SWITCH}false\n");
    }
    fresh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_lines_change() {
        let folder = std::env::temp_dir().join(format!("suzu-equalizer-{}", std::process::id()));
        let account = folder.join("settings/Users/k-user/prefs");
        fs::create_dir_all(account.parent().unwrap()).unwrap();
        let theirs = "app.locale=\"en\"\naudio.equalizer_migrated_to_ps=true\n";
        fs::write(&account, theirs).unwrap();
        // Nobody asked for it yet, so nothing is touched.
        write(&folder, &[0; 6]).unwrap();
        assert_eq!(fs::read_to_string(&account).unwrap(), theirs);

        write(&folder, &[6, 0, 0, 0, 0, 1]).unwrap();
        write(&folder, &[12, 0, 0, -3, 0, -12]).unwrap();
        assert_eq!(fs::read_to_string(&account).unwrap(), format!("{theirs}audio.equalizer_v2=true\n\
            audio.equalizer.low_shelf_gain_v2=2147483647\naudio.equalizer.low_peak_gain_v2=0\n\
            audio.equalizer.low_mid_peak_gain_v2=0\naudio.equalizer.high_mid_peak_gain_v2=-536870911\n\
            audio.equalizer.high_peak_gain_v2=0\naudio.equalizer.high_shelf_gain_v2=-2147483647\n"));

        write(&folder, &[0; 6]).unwrap();
        assert_eq!(fs::read_to_string(&account).unwrap(), format!("{theirs}audio.equalizer_v2=false\n"));
        fs::remove_dir_all(&folder).unwrap();
    }
}
