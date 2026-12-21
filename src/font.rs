//! Font discovery and memory-mapped loading for the software renderer.

use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

const COMMON_FONTS: &[&str] = &[
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/truetype/liberation2/LiberationMono-Regular.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
    "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    "/usr/share/fonts/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
];

/// A read-only mapping of a font file. The mapping stays alive for the
/// lifetime of this value and is unmapped in `Drop`.
pub struct MappedFontData {
    ptr: *mut libc::c_void,
    len: usize,
    path: PathBuf,
}

impl MappedFontData {
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: `ptr` is a valid read-only mapping of `len` bytes owned by
        // this struct and never mutated.
        unsafe { std::slice::from_raw_parts(self.ptr.cast::<u8>(), self.len) }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for MappedFontData {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            // SAFETY: `ptr`/`len` come from a successful mmap owned uniquely.
            unsafe {
                libc::munmap(self.ptr, self.len);
            }
        }
    }
}

/// Locate a font from `--font`, `RTERM_FONT`, common paths or a recursive
/// `/usr/share/fonts` scan without reading it into the heap.
pub fn find_font_path(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        return Ok(path.to_path_buf());
    }
    if let Some(env_path) = std::env::var_os("RTERM_FONT") {
        let path = PathBuf::from(env_path);
        if path.is_file() {
            return Ok(path);
        }
    }
    for candidate in COMMON_FONTS {
        let path = Path::new(candidate);
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
    }
    if let Some(path) = find_ttf(Path::new("/usr/share/fonts"), 0) {
        return Ok(path);
    }
    Err("no font found: pass --font PATH or set RTERM_FONT".into())
}

/// Map a font file with `mmap(PROT_READ, MAP_PRIVATE)` — no heap copy.
pub fn map_font_file(path: &Path) -> Result<MappedFontData, String> {
    let file =
        File::open(path).map_err(|err| format!("failed to open font {}: {err}", path.display()))?;
    let len = file
        .metadata()
        .map_err(|err| format!("failed to stat font {}: {err}", path.display()))?
        .len() as usize;
    if len == 0 {
        return Err(format!("font {} is empty", path.display()));
    }
    // SAFETY: `file` is an open read-only descriptor; the mapping is
    // read-only and private, owned by the returned value.
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            file.as_raw_fd(),
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return Err(format!(
            "failed to mmap font {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(MappedFontData {
        ptr,
        len,
        path: path.to_path_buf(),
    })
}

/// Load a font into a heap buffer. Production uses [`map_font_file`]; this
/// helper remains available for callers/tests that already own bytes.
pub fn load_font_bytes(explicit: Option<&Path>) -> Result<(PathBuf, Vec<u8>), String> {
    let path = find_font_path(explicit)?;
    let bytes =
        fs::read(&path).map_err(|err| format!("failed to read font {}: {err}", path.display()))?;
    Ok((path, bytes))
}

fn find_ttf(dir: &Path, depth: usize) -> Option<PathBuf> {
    if depth > 6 {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    let mut fallback = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_ttf(&path, depth + 1) {
                let is_mono = found
                    .file_name()
                    .map(|name| name.to_string_lossy().to_lowercase().contains("mono"))
                    .unwrap_or(false);
                if is_mono {
                    return Some(found);
                }
                if fallback.is_none() {
                    fallback = Some(found);
                }
            }
        } else if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ttf"))
        {
            let is_mono = path
                .file_name()
                .map(|name| name.to_string_lossy().to_lowercase().contains("mono"))
                .unwrap_or(false);
            if is_mono {
                return Some(path);
            }
            if fallback.is_none() {
                fallback = Some(path);
            }
        }
    }
    fallback
}
