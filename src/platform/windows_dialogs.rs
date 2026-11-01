//! Raw Win32 common file dialogs (`comdlg32`).
//!
//! GPUI's path prompt cannot filter by extension, so Windows uses the classic
//! Explorer open/save dialogs. They run on a worker thread (see `windows.rs`),
//! which is safe because the common dialogs pump their own message loop.

use std::{
    ffi::{OsString, c_void},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr,
};

type Hwnd = *mut c_void;

#[repr(C)]
struct OpenFileNameW {
    l_struct_size: u32,
    hwnd_owner: Hwnd,
    h_instance: *mut c_void,
    lpstr_filter: *const u16,
    lpstr_custom_filter: *mut u16,
    n_max_cust_filter: u32,
    n_filter_index: u32,
    lpstr_file: *mut u16,
    n_max_file: u32,
    lpstr_file_title: *mut u16,
    n_max_file_title: u32,
    lpstr_initial_dir: *const u16,
    lpstr_title: *const u16,
    flags: u32,
    n_file_offset: u16,
    n_file_extension: u16,
    lpstr_def_ext: *const u16,
    l_cust_data: isize,
    lpfn_hook: *mut c_void,
    lp_template_name: *const u16,
    pv_reserved: *mut c_void,
    dw_reserved: u32,
    flags_ex: u32,
}

#[link(name = "comdlg32")]
unsafe extern "system" {
    fn GetOpenFileNameW(ofn: *mut OpenFileNameW) -> i32;
    fn GetSaveFileNameW(ofn: *mut OpenFileNameW) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetForegroundWindow() -> Hwnd;
}

const OFN_OVERWRITEPROMPT: u32 = 0x0000_0002;
const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
const OFN_ALLOWMULTISELECT: u32 = 0x0000_0200;
const OFN_EXPLORER: u32 = 0x0008_0000;

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Build the Win32 filter string (`description\0pattern\0...\0\0`).
fn filters(extensions: &[&str], all_files: bool) -> Vec<u16> {
    let patterns: Vec<String> = extensions.iter().map(|ext| format!("*.{ext}")).collect();
    if patterns.is_empty() {
        return Vec::new();
    }
    let mut text = format!("Images ({})\0{}\0", patterns.join(";"), patterns.join(";"));
    if all_files {
        text.push_str("All files (*.*)\0*.*\0");
    }
    text.push('\0');
    text.encode_utf16().collect()
}

fn split_selection(buffer: &[u16]) -> Vec<OsString> {
    let mut result = Vec::new();
    let mut start = 0;
    for (index, value) in buffer.iter().enumerate() {
        if *value == 0 {
            if index == start {
                break;
            }
            result.push(OsString::from_wide(&buffer[start..index]));
            start = index + 1;
        }
    }
    result
}

fn selection_paths(tokens: Vec<OsString>) -> Option<Vec<PathBuf>> {
    match tokens.as_slice() {
        [] => None,
        [single] => Some(vec![PathBuf::from(single)]),
        [directory, files @ ..] => {
            let directory = PathBuf::from(directory);
            let paths: Vec<PathBuf> = files
                .iter()
                .map(|file| {
                    let path = PathBuf::from(file);
                    if path.is_absolute() {
                        path
                    } else {
                        directory.join(path)
                    }
                })
                .collect();
            (!paths.is_empty()).then_some(paths)
        }
    }
}

/// Show the multi/single-select Open dialog and return the chosen paths.
pub fn open_files(
    extensions: &[&str],
    multiple: bool,
    directory: Option<&Path>,
) -> Option<Vec<PathBuf>> {
    let filter = filters(extensions, true);
    let initial = directory.map(wide_path);
    let mut buffer = vec![0u16; 64 * 1024];
    let mut ofn = OpenFileNameW {
        l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
        hwnd_owner: unsafe { GetForegroundWindow() },
        h_instance: ptr::null_mut(),
        lpstr_filter: filter.as_ptr(),
        lpstr_custom_filter: ptr::null_mut(),
        n_max_cust_filter: 0,
        n_filter_index: 1,
        lpstr_file: buffer.as_mut_ptr(),
        n_max_file: buffer.len() as u32,
        lpstr_file_title: ptr::null_mut(),
        n_max_file_title: 0,
        lpstr_initial_dir: initial.as_ref().map_or(ptr::null(), |value| value.as_ptr()),
        lpstr_title: ptr::null(),
        flags: OFN_EXPLORER
            | OFN_FILEMUSTEXIST
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR
            | if multiple { OFN_ALLOWMULTISELECT } else { 0 },
        n_file_offset: 0,
        n_file_extension: 0,
        lpstr_def_ext: ptr::null(),
        l_cust_data: 0,
        lpfn_hook: ptr::null_mut(),
        lp_template_name: ptr::null(),
        pv_reserved: ptr::null_mut(),
        dw_reserved: 0,
        flags_ex: 0,
    };
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return None;
    }
    selection_paths(split_selection(&buffer))
}

/// Show the Save dialog and return the chosen path.
pub fn save_file(directory: &Path, suggested_name: &str, extensions: &[&str]) -> Option<PathBuf> {
    let filter = filters(extensions, false);
    let initial = wide_path(directory);
    let default_extension = extensions.first().map(|extension| wide(extension));
    let mut buffer = suggested_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<u16>>();
    buffer.resize(64 * 1024, 0);
    let mut ofn = OpenFileNameW {
        l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
        hwnd_owner: unsafe { GetForegroundWindow() },
        h_instance: ptr::null_mut(),
        lpstr_filter: filter.as_ptr(),
        lpstr_custom_filter: ptr::null_mut(),
        n_max_cust_filter: 0,
        n_filter_index: 1,
        lpstr_file: buffer.as_mut_ptr(),
        n_max_file: buffer.len() as u32,
        lpstr_file_title: ptr::null_mut(),
        n_max_file_title: 0,
        lpstr_initial_dir: initial.as_ptr(),
        lpstr_title: ptr::null(),
        flags: OFN_EXPLORER | OFN_PATHMUSTEXIST | OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR,
        n_file_offset: 0,
        n_file_extension: 0,
        lpstr_def_ext: default_extension
            .as_ref()
            .map_or(ptr::null(), |value| value.as_ptr()),
        l_cust_data: 0,
        lpfn_hook: ptr::null_mut(),
        lp_template_name: ptr::null(),
        pv_reserved: ptr::null_mut(),
        dw_reserved: 0,
        flags_ex: 0,
    };
    if unsafe { GetSaveFileNameW(&mut ofn) } == 0 {
        return None;
    }
    split_selection(&buffer).first().map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_string_ends_with_a_double_nul() {
        let filter = filters(&["png", "jpg"], true);
        assert!(filter.len() >= 2);
        assert_eq!(&filter[filter.len() - 2..], &[0, 0]);
    }

    #[test]
    fn multi_selection_joins_the_directory() {
        let tokens = vec![
            OsString::from(r"C:\Photos"),
            OsString::from("a.jpg"),
            OsString::from("b.png"),
        ];
        let paths = selection_paths(tokens).unwrap();
        assert_eq!(
            paths,
            vec![
                PathBuf::from(r"C:\Photos\a.jpg"),
                PathBuf::from(r"C:\Photos\b.png")
            ]
        );
    }

    #[test]
    fn single_selection_is_the_full_path() {
        let tokens = vec![OsString::from(r"C:\Photos\a.jpg")];
        assert_eq!(
            selection_paths(tokens),
            Some(vec![PathBuf::from(r"C:\Photos\a.jpg")])
        );
    }
}
