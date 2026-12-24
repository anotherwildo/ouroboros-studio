//! How the suite's standalone apps start.

/// The app's arguments, with the ones added that let it hear you without being told
/// devices' names. `native` is whether it was built with packaging/native-audio.sh
/// (macOS and Windows), which is what understands "default" and "all".
pub fn args(given: Vec<String>, audio_in: bool, midi_in: bool, native: bool) -> Vec<String> {
    let mut args = given;
    let has = |args: &[String], name: &str| args.iter().any(|a| a == name || a.starts_with(&format!("{name}=")));
    if has(&args, "--help") || has(&args, "-h") {
        return args;
    }
    let mut add = |name: &str, value: &str| {
        if !has(&args, name) {
            args.push(name.into());
            args.push(value.into());
        }
    };
    if audio_in && cfg!(target_os = "linux") {
        add("--connect-jack-inputs", "system:capture_1,system:capture_2");
    }
    if audio_in && native {
        add("--input-device", "default");
    }
    if midi_in && native {
        add("--midi-input", "all");
    }
    args
}

/// A Windows app has no terminal to write to, so nih-plug's messages go to log.txt in
/// `%APPDATA%\\<folder>`. Call this first.
pub fn log_to_file(folder: &str) {
    if cfg!(windows) && std::env::var_os("NIH_LOG").is_none() {
        let dir = crate::platform::data_home().join(folder);
        if std::fs::create_dir_all(&dir).is_ok() {
            let log = dir.join("log.txt");
            let _ = std::fs::remove_file(&log);
            std::env::set_var("NIH_LOG", log);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::args;

    fn run(given: &[&str], audio: bool, midi: bool) -> String {
        args(given.iter().map(|s| s.to_string()).collect(), audio, midi, true).join(" ")
    }

    #[test]
    fn adds_the_default_devices_unless_told_otherwise() {
        assert!(run(&["app"], true, true).ends_with("--input-device default --midi-input all"));
        assert_eq!(run(&["app"], false, true), "app --midi-input all");
        assert_eq!(run(&["app", "--midi-input=Keys"], false, true), "app --midi-input=Keys");
        assert_eq!(run(&["app", "--midi-input", "Keys"], false, true), "app --midi-input Keys");
        assert_eq!(run(&["app", "--help"], true, true), "app --help");
        assert!(!args(vec!["app".into()], true, true, false).iter().any(|a| a == "--midi-input"));
    }
}
