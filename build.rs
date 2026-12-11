use std::{env, fs, path::PathBuf};

fn find_icon(dir: &PathBuf) -> Option<PathBuf> {
    for n in ["icon.ico", "icon.png"] {
        if dir.join(n).is_file() {
            return Some(dir.join(n));
        }
    }
    for ext in ["ico", "png"] {
        if let Ok(rd) = fs::read_dir(dir) {
            let mut v: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().and_then(|e| e.to_str()).map_or(false, |e| e.eq_ignore_ascii_case(ext))).collect();
            v.sort();
            if let Some(p) = v.into_iter().next() {
                return Some(p);
            }
        }
    }
    None
}

fn png_to_ico(png: &[u8]) -> Option<Vec<u8>> {
    if png.len() < 24 || &png[1..4] != b"PNG" {
        return None;
    }
    let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    let b = |v: u32| if v >= 256 { 0u8 } else { v as u8 };
    let mut o = vec![0, 0, 1, 0, 1, 0, b(w), b(h), 0, 0, 1, 0, 32, 0];
    o.extend_from_slice(&(png.len() as u32).to_le_bytes());
    o.extend_from_slice(&22u32.to_le_bytes());
    o.extend_from_slice(png);
    Some(o)
}

#[cfg(windows)]
fn embed(ico: &str) {
    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico);
    if let Err(e) = res.compile() {
        println!("cargo:warning=could not embed exe icon: {e}");
    }
}

#[cfg(not(windows))]
fn embed(_: &str) {}

fn main() {
    let dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let bin = out_dir.join("icon.bin");
    match find_icon(&dir) {
        Some(p) => {
            let data = fs::read(&p).unwrap_or_default();
            let _ = fs::write(&bin, &data);
            let ico_path = if p.extension().and_then(|e| e.to_str()).map_or(false, |e| e.eq_ignore_ascii_case("ico")) {
                Some(p.clone())
            } else {
                png_to_ico(&data).and_then(|ico| {
                    let t = out_dir.join("app_icon.ico");
                    fs::write(&t, ico).ok().map(|_| t)
                })
            };
            if env::var("CARGO_CFG_TARGET_OS").map_or(false, |t| t == "windows") {
                if let Some(i) = ico_path {
                    embed(&i.to_string_lossy());
                }
            }
        }
        None => {
            let _ = fs::write(&bin, b"");
        }
    }
    println!("cargo:rerun-if-changed=.");
}
