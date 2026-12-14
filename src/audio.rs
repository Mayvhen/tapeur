//! The only preferences written to disk are mute and volume, outside the frame loop.
use gtk4::glib;
use std::path::Path;

pub fn directory() -> std::path::PathBuf {
    glib::user_config_dir().join("tapeur")
}

pub fn read(dir: &Path) -> Option<(bool, f64)> {
    use std::io::Read;
    let file = std::fs::File::open(dir.join("audio.json")).ok()?;
    let mut bytes = Vec::new();
    file.take(129).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 128 {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let volume = value["volume"].as_f64()?;
    (0.0..=100.0)
        .contains(&volume)
        .then_some((value["muted"].as_bool()?, volume))
}

pub fn save(dir: &Path, (muted, volume): (bool, f64)) -> Result<(), Box<dyn std::error::Error>> {
    let json = serde_json::json!({"muted": muted, "volume": volume});
    std::fs::create_dir_all(dir)?;
    glib::file_set_contents(dir.join("audio.json"), json.to_string().as_bytes())?;
    Ok(())
}

#[test]
fn preferences_roundtrip_and_reject_invalid_levels() {
    let dir = std::env::temp_dir().join(format!("tapeur-audio-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    assert!(read(&dir).is_none());
    for settings in [(false, 24.5), (true, 0.0), (true, 100.0)] {
        save(&dir, settings).unwrap();
        assert_eq!(read(&dir), Some(settings));
    }
    std::fs::write(dir.join("audio.json"), r#"{"muted":false,"volume":101}"#).unwrap();
    assert!(read(&dir).is_none());
    std::fs::write(
        dir.join("audio.json"),
        format!("{:<129}", r#"{"muted":false,"volume":32}"#),
    )
    .unwrap();
    assert!(read(&dir).is_none());
    std::fs::remove_file(dir.join("audio.json")).unwrap();
    std::fs::remove_dir(dir).unwrap();
}
