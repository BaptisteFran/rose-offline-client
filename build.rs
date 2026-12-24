use std::{env, fs, path::PathBuf};

fn main() {
    let source = "../rosebrowser/PATCH_NOTES.md";
    println!("cargo:rerun-if-changed={source}");
    let markdown = fs::read_to_string(source).expect("read Rose Portal patch notes");
    let mut lines = markdown.lines();
    let version = lines.find_map(|line| line.strip_prefix("## Version "));
    let mut notice = String::new();
    if let Some(version) = version {
        notice.push_str(version.trim());
        notice.push('\n');
        for line in lines.take_while(|line| !line.starts_with("## ")) {
            let line = line.strip_prefix("### ").unwrap_or(line);
            let line = line
                .strip_prefix("- ")
                .map_or_else(|| line.to_owned(), |bullet| format!("• {bullet}"));
            notice.push_str(&line.replace("**", ""));
            notice.push('\n');
        }
    }
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    fs::write(output.join("patch-notice.txt"), notice).expect("write current patch notice");
}
