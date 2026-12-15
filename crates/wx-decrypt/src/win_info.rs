//! Universal local Windows WeChat v3 & v4 process inspection, data-dir resolution,
//! and verified database key discovery (mirrors `wxManager.decrypt.{wx_info_v3, wx_info_v4}`).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use wx_core::{Result, WeChatVersion, WxError};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeChatProcessInfo {
    pub pid: u32,
    pub process_name: String,
    pub version_family: WeChatVersion,
    pub exe_path: String,
    /// Account root directory (e.g. `...\WeChat Files\wxid_xxx` or `...\xwechat_files\wxid_xxx`).
    pub wx_dir: Option<String>,
    /// Encrypted database directory (`...\Msg` for v3, `...\db_storage` for v4).
    pub db_src_dir: Option<String>,
    pub wxid: Option<String>,
    pub nickname: Option<String>,
    pub mobile: Option<String>,
    pub account: Option<String>,
    pub key_hex: Option<String>,
    pub key_verified: bool,
    /// Per-DB derived 32-byte `enc_key` hex keyed by 16-byte page-1 salt hex (Weixin 4.1 / 4.2.x).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub per_db_keys: HashMap<String, String>,
}

/// Version offset entry matching `_internal/exporter/resources/version_list.json`:
/// `[name_offset, account_offset, mobile_offset, mail_offset, key_offset]`.
pub type VersionOffsetMap = HashMap<String, Vec<u64>>;

pub fn load_version_offsets(path: impl AsRef<Path>) -> Result<VersionOffsetMap> {
    let text = std::fs::read_to_string(path)?;
    serde_json::from_str(&text).map_err(|e| WxError::Parse(e.to_string()))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DetectedWeChatEnv {
    pub running: bool,
    pub pid: Option<u32>,
    pub process_name: String,
    pub version_family: Option<WeChatVersion>,
    pub version_str: String,
    pub exe_path: String,
    pub dll_path: String,
    pub data_root: String,
}

/// Fast (< 5ms), non-invasive detection of running or installed WeChat PC (v3 / v4):
/// returns PID, exact version string (e.g. `3.9.12.55`), executable/DLL path, and data root.
pub fn detect_wechat_env() -> DetectedWeChatEnv {
    #[cfg(windows)]
    {
        windows_impl::detect_env()
    }
    #[cfg(not(windows))]
    {
        DetectedWeChatEnv::default()
    }
}

/// Enumerate running local WeChat PC processes (`WeChat.exe` for v3, `Weixin.exe` for v4)
/// and automatically extract `wxid`, `wx_dir`, `db_src_dir`, and verified SQLCipher key.
pub fn discover_wechat_processes(
    version_list_path: Option<&Path>,
) -> Result<Vec<WeChatProcessInfo>> {
    #[cfg(windows)]
    {
        windows_impl::discover(version_list_path)
    }
    #[cfg(not(windows))]
    {
        let _ = version_list_path;
        Ok(Vec::new())
    }
}

/// Complete one-click pipeline: detect running WeChat -> extract verified key & DB dir ->
/// parallel decrypt all `.db` files -> detect v4 `.dat` XOR key -> return decrypted DB dir.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OneClickResult {
    pub info: WeChatProcessInfo,
    pub decrypted_db_dir: PathBuf,
    pub total_dbs: usize,
    pub decrypted_dbs: usize,
    pub failed_dbs: usize,
    pub xor_key: u8,
}

pub fn one_click_extract_and_decrypt(
    out_root: impl AsRef<Path>,
    version_list_path: Option<&Path>,
    on_progress: impl Fn(&str) + Sync,
) -> Result<OneClickResult> {
    on_progress("1/4 正在检测本机运行中的微信进程...");
    let procs = discover_wechat_processes(version_list_path)?;
    if procs.is_empty() {
        return Err(WxError::Database(
            "未检测到正在运行的微信，请先登录电脑版微信（WeChat 3.x 或 Weixin 4.x）后再试".into(),
        ));
    }

    // Prefer an account that already has a verified key (or per-DB keys) + db_src_dir
    let info = procs
        .iter()
        .find(|p| p.key_verified && p.db_src_dir.is_some())
        .or_else(|| {
            procs
                .iter()
                .find(|p| (p.key_hex.is_some() || !p.per_db_keys.is_empty()) && p.db_src_dir.is_some())
        })
        .cloned()
        .unwrap_or_else(|| procs[0].clone());

    if info.key_hex.is_none() && info.per_db_keys.is_empty() {
        return Err(WxError::InvalidKey(format!(
            "已检测到 {} (PID {})，但未能自动提取数据库密钥；请确认微信已完全登录后重试（或尝试以管理员身份运行）",
            info.process_name, info.pid
        )));
    }
    let Some(db_src) = info.db_src_dir.clone() else {
        return Err(WxError::Database(format!(
            "已提取密钥，但未能定位 {} 的数据库目录；请确认微信已登录并完成消息同步",
            info.process_name
        )));
    };

    let wxid_folder = info
        .wxid
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("default_account");
    let safe_wxid: String = wxid_folder
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dest_dir = if info.version_family == WeChatVersion::V4 {
        out_root.as_ref().join(&safe_wxid).join("db_storage")
    } else {
        out_root.as_ref().join(&safe_wxid).join("Msg")
    };

    on_progress(&format!(
        "2/4 已获取 {:?} 密钥，正在多核流式解密数据库...",
        info.version_family
    ));

    let report = if info.version_family == WeChatVersion::V4 && !info.per_db_keys.is_empty() {
        let mut salt_map: HashMap<[u8; 16], [u8; 32]> = HashMap::with_capacity(info.per_db_keys.len());
        for (salt_hex, key_hex) in &info.per_db_keys {
            if let (Ok(sb), Ok(kb)) = (hex::decode(salt_hex), hex::decode(key_hex))
                && sb.len() == 16
                && kb.len() == 32
            {
                salt_map.insert(sb.try_into().unwrap(), kb.try_into().unwrap());
            }
        }
        crate::batch::decrypt_db_dir_v4_per_db(
            &salt_map,
            Path::new(&db_src),
            &dest_dir,
            true,
            |done, total| {
                on_progress(&format!("2/4 正在多核解密数据库 ({done}/{total})..."));
            },
        )?
    } else {
        let key_hex = info.key_hex.as_deref().unwrap_or_default();
        crate::batch::decrypt_db_dir_with_progress(
            key_hex,
            Path::new(&db_src),
            &dest_dir,
            info.version_family == WeChatVersion::V4,
            true,
            |done, total| {
                on_progress(&format!("2/4 正在多核解密数据库 ({done}/{total})..."));
            },
        )?
    };

    if report.succeeded == 0 {
        let first_err = report
            .errors
            .first()
            .cloned()
            .unwrap_or_else(|| "无可用 .db 文件".to_string());
        return Err(WxError::DecryptionFailed(format!(
            "数据库解密失败（共 {} 个文件，0 个成功）：{first_err}",
            report.total
        )));
    }

    on_progress("3/4 正在检测图片解码参数...");
    let xor_key = if info.version_family == WeChatVersion::V4 {
        info.wx_dir
            .as_deref()
            .and_then(crate::detect_v4_xor_key_from_dir)
            .unwrap_or(0)
    } else {
        0
    };

    on_progress(&format!(
        "4/4 解密完成：成功 {}/{} 个数据库",
        report.succeeded, report.total
    ));

    Ok(OneClickResult {
        info,
        decrypted_db_dir: dest_dir,
        total_dbs: report.total,
        decrypted_dbs: report.succeeded,
        failed_dbs: report.failed,
        xor_key,
    })
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use crate::db_v3::{SQLITE_HEADER, verify_db_key_v3};
    use crate::db_v4::{verify_db_key_v4, verify_raw_enc_key_v4};
    use rayon::prelude::*;
    use std::collections::{HashMap, HashSet};
    use std::ffi::OsString;
    use std::mem::{size_of, zeroed};
    use std::os::windows::ffi::OsStringExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, PROCESSENTRY32W,
        Process32FirstW, Process32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ,
        PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY,
        PAGE_READWRITE, PAGE_WRITECOPY, VirtualQueryEx,
    };
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };

    const MAX_REGION_READ: usize = 256 * 1024 * 1024;
    const MIN_USER_PTR: usize = 0x10000;
    const MAX_USER_PTR: usize = 0x0000_7FFF_FFFF_FFFF;

    fn utf16_nul_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        OsString::from_wide(&buf[..len])
            .to_string_lossy()
            .into_owned()
    }

    fn read_reg_sz(subkey: &str, value_name: &str) -> Option<String> {
        unsafe {
            let sub_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
            let val_w: Vec<u16> = value_name.encode_utf16().chain(Some(0)).collect();
            let mut hkey: HKEY = std::ptr::null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) == 0 {
                let mut reg_type = 0u32;
                let mut buf = [0u16; 512];
                let mut buf_bytes = (buf.len() * 2) as u32;
                let rc = RegQueryValueExW(
                    hkey,
                    val_w.as_ptr(),
                    std::ptr::null_mut(),
                    &mut reg_type,
                    buf.as_mut_ptr() as *mut u8,
                    &mut buf_bytes,
                );
                RegCloseKey(hkey);
                if rc == 0 && (reg_type == REG_SZ || reg_type == 2) {
                    let s = utf16_nul_to_string(&buf);
                    if !s.is_empty() {
                        return Some(s);
                    }
                }
            }
        }
        None
    }

    fn read_wechat_v3_files_root() -> Option<PathBuf> {
        let mut raw = read_reg_sz(r"Software\Tencent\WeChat", "FileSavePath");
        if raw.is_none()
            && let Some(profile) = std::env::var_os("USERPROFILE")
        {
            let ini = PathBuf::from(profile)
                .join(r"AppData\Roaming\Tencent\WeChat\All Users\config\3ebffe94.ini");
            if let Ok(content) = std::fs::read_to_string(ini) {
                let trimmed = content.trim();
                if !trimmed.is_empty() {
                    raw = Some(trimmed.to_string());
                }
            }
        }
        if let Some(p) = raw
            && p != "MyDocument:"
        {
            let candidate = PathBuf::from(&p).join("WeChat Files");
            if candidate.exists() {
                return Some(candidate);
            }
            let direct = PathBuf::from(&p);
            if direct.exists() {
                return Some(direct);
            }
        }
        if let Some(personal) = read_reg_sz(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders",
            "Personal",
        ) {
            let expanded = if let Some(profile) = std::env::var_os("USERPROFILE") {
                personal.replace("%USERPROFILE%", &profile.to_string_lossy())
            } else {
                personal
            };
            let cand = PathBuf::from(expanded).join("WeChat Files");
            if cand.exists() {
                return Some(cand);
            }
        }
        std::env::var_os("USERPROFILE")
            .map(|p| PathBuf::from(p).join("Documents").join("WeChat Files"))
            .filter(|p| p.exists())
    }

    struct ModuleInfo {
        base: usize,
        size: usize,
        exe_path: String,
    }

    fn find_module(pid: u32, target_module: &str) -> Option<ModuleInfo> {
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
            if snap == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut me: MODULEENTRY32W = zeroed();
            me.dwSize = size_of::<MODULEENTRY32W>() as u32;
            let mut res = None;
            if Module32FirstW(snap, &mut me) != 0 {
                loop {
                    let mod_name = utf16_nul_to_string(&me.szModule);
                    if mod_name.eq_ignore_ascii_case(target_module) {
                        res = Some(ModuleInfo {
                            base: me.modBaseAddr as usize,
                            size: me.modBaseSize as usize,
                            exe_path: utf16_nul_to_string(&me.szExePath),
                        });
                        break;
                    }
                    if Module32NextW(snap, &mut me) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
            res
        }
    }

    fn read_mem(handle: HANDLE, addr: usize, len: usize) -> Option<Vec<u8>> {
        if addr < MIN_USER_PTR || addr > MAX_USER_PTR || len == 0 || len > MAX_REGION_READ {
            return None;
        }
        let mut buf = vec![0u8; len];
        let mut read = 0usize;
        let ok = unsafe {
            ReadProcessMemory(
                handle,
                addr as *const _,
                buf.as_mut_ptr() as *mut _,
                len,
                &mut read,
            )
        };
        if ok != 0 && read > 0 {
            buf.truncate(read);
            Some(buf)
        } else {
            None
        }
    }

    fn read_cstr(handle: HANDLE, addr: usize, max_len: usize) -> Option<String> {
        let bytes = read_mem(handle, addr, max_len)?;
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        let s = String::from_utf8_lossy(&bytes[..end]).trim().to_string();
        if s.is_empty() { None } else { Some(s) }
    }

    fn enumerate_memory_regions(handle: HANDLE, private_rw_only: bool) -> Vec<(usize, usize)> {
        let mut regions = Vec::new();
        let mut addr = MIN_USER_PTR;
        while addr < MAX_USER_PTR {
            let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { zeroed() };
            let ret = unsafe {
                VirtualQueryEx(
                    handle,
                    addr as *const _,
                    &mut mbi,
                    size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            if ret == 0 || mbi.RegionSize == 0 {
                break;
            }
            let next = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
            let readable = mbi.State == MEM_COMMIT
                && (mbi.Protect & (PAGE_GUARD | PAGE_NOACCESS)) == 0
                && if private_rw_only {
                    mbi.Type == MEM_PRIVATE && (mbi.Protect & PAGE_READWRITE) != 0
                } else {
                    (mbi.Protect
                        & (PAGE_READWRITE
                            | PAGE_READONLY
                            | PAGE_WRITECOPY
                            | PAGE_EXECUTE_READ
                            | PAGE_EXECUTE_READWRITE
                            | PAGE_EXECUTE_WRITECOPY))
                        != 0
                };
            if readable && mbi.RegionSize <= MAX_REGION_READ {
                regions.push((mbi.BaseAddress as usize, mbi.RegionSize));
            }
            if next <= addr {
                break;
            }
            addr = next;
        }
        regions
    }

    fn find_all_subslice(haystack: &[u8], needle: &[u8]) -> Vec<usize> {
        if needle.is_empty() || haystack.len() < needle.len() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut i = 0;
        let last = haystack.len() - needle.len();
        let first = needle[0];
        while i <= last {
            if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
                out.push(i);
                i += needle.len();
            } else {
                i += 1;
            }
        }
        out
    }

    fn read_first_page(path: &Path) -> Option<Vec<u8>> {
        use std::io::Read;
        let mut f = std::fs::File::open(path).ok()?;
        let mut buf = vec![0u8; 4096];
        f.read_exact(&mut buf).ok()?;
        Some(buf)
    }

    /// Extract active `wxid` and full account directory from `WeChat.exe` memory (`\Msg\FTSContact`).
    fn scan_v3_wxid_and_dir(handle: HANDLE) -> (Option<String>, Option<PathBuf>) {
        let needle = b"\\Msg\\FTSContact";
        let mut wxid_votes: HashMap<String, usize> = HashMap::new();
        let mut dir_votes: HashMap<PathBuf, usize> = HashMap::new();

        for (base, size) in enumerate_memory_regions(handle, true) {
            let Some(buf) = read_mem(handle, base, size) else {
                continue;
            };
            for pos in find_all_subslice(&buf, needle) {
                let start = pos.saturating_sub(140);
                let slice = &buf[start..pos];
                // Trim leading up to drive letter `X:\` or last NUL
                let after_nul = slice
                    .iter()
                    .rposition(|&b| b == 0)
                    .map(|p| p + 1)
                    .unwrap_or(0);
                let raw_str = String::from_utf8_lossy(&slice[after_nul..]);
                if let Some(drive_idx) = raw_str.find(":\\")
                    && drive_idx >= 1
                {
                    let candidate_dir = PathBuf::from(&raw_str[drive_idx - 1..]);
                    if candidate_dir.join("Msg").join("MicroMsg.db").exists() {
                        *dir_votes.entry(candidate_dir.clone()).or_insert(0) += 1;
                        if let Some(name) = candidate_dir.file_name().and_then(|s| s.to_str()) {
                            *wxid_votes.entry(name.to_string()).or_insert(0) += 1;
                        }
                    }
                } else if let Some(wxid) = raw_str.rsplit('\\').next()
                    && !wxid.is_empty()
                    && wxid.len() <= 48
                {
                    *wxid_votes.entry(wxid.to_string()).or_insert(0) += 1;
                }
            }
            if dir_votes.values().copied().sum::<usize>() >= 8 {
                break;
            }
        }

        let best_dir = dir_votes
            .into_iter()
            .max_by_key(|(_, c)| *c)
            .map(|(p, _)| p);
        let best_wxid = wxid_votes
            .into_iter()
            .max_by_key(|(_, c)| *c)
            .map(|(w, _)| w);
        (best_wxid, best_dir)
    }

    /// Enumerate committed readable regions overlapping `[range_start, range_end)`.
    fn enumerate_regions_in_range(
        handle: HANDLE,
        range_start: usize,
        range_end: usize,
    ) -> Vec<(usize, usize)> {
        let mut regions = Vec::new();
        let mut addr = range_start;
        while addr < range_end {
            let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { zeroed() };
            let ret = unsafe {
                VirtualQueryEx(
                    handle,
                    addr as *const _,
                    &mut mbi,
                    size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            if ret == 0 || mbi.RegionSize == 0 {
                break;
            }
            let r_base = mbi.BaseAddress as usize;
            let r_end = r_base.saturating_add(mbi.RegionSize);
            let readable = mbi.State == MEM_COMMIT
                && (mbi.Protect & (PAGE_GUARD | PAGE_NOACCESS)) == 0
                && (mbi.Protect & (PAGE_READWRITE | PAGE_READONLY | PAGE_WRITECOPY)) != 0;
            if readable {
                let s = r_base.max(range_start);
                let e = r_end.min(range_end);
                if e > s && (e - s) <= MAX_REGION_READ {
                    regions.push((s, e - s));
                }
            }
            if r_end <= addr {
                break;
            }
            addr = r_end;
        }
        regions
    }

    /// Universal v3 key scanner: walks committed readable regions of `WeChatWin.dll`
    /// around `"iphone\0"` / `"android\0"` / `"ipad\0"`, dereferences candidate 8-byte pointers,
    /// and verifies against `MicroMsg.db` page 1 HMAC-SHA1.
    fn scan_v3_key_universal(
        handle: HANDLE,
        dll: &ModuleInfo,
        micro_msg_page1: &[u8],
    ) -> Option<[u8; 32]> {
        let dll_end = dll.base.saturating_add(dll.size);
        let mut ptr_candidates: HashSet<usize> = HashSet::new();

        for (r_base, r_size) in enumerate_regions_in_range(handle, dll.base, dll_end) {
            let Some(region_bytes) = read_mem(handle, r_base, r_size) else {
                continue;
            };
            for marker in [b"iphone\0".as_slice(), b"android\0".as_slice(), b"ipad\0".as_slice()] {
                for pos in find_all_subslice(&region_bytes, marker) {
                    let lo = pos.saturating_sub(2400);
                    let hi = (pos + 2400).min(region_bytes.len().saturating_sub(8));
                    let mut off = lo & !3;
                    while off <= hi {
                        let ptr = usize::from_le_bytes(
                            region_bytes[off..off + 8].try_into().unwrap(),
                        );
                        if (MIN_USER_PTR..=MAX_USER_PTR).contains(&ptr) {
                            ptr_candidates.insert(ptr);
                        }
                        off += 4;
                    }
                }
            }
        }

        let mut key_candidates: HashSet<[u8; 32]> = HashSet::new();
        for ptr in ptr_candidates {
            if let Some(kb) = read_mem(handle, ptr, 32)
                && kb.len() == 32
                && kb.iter().any(|&b| b != 0)
            {
                let arr: [u8; 32] = kb.try_into().unwrap();
                key_candidates.insert(arr);
            }
        }

        let list: Vec<[u8; 32]> = key_candidates.into_iter().collect();
        let found = AtomicBool::new(false);
        list.par_iter().find_map_any(|k| {
            if found.load(Ordering::Relaxed) {
                return None;
            }
            if verify_db_key_v3(k, micro_msg_page1) {
                found.store(true, Ordering::Relaxed);
                Some(*k)
            } else {
                None
            }
        })
    }

    /// Scan `Weixin.exe` (v4) memory for `...\xwechat_files\<wxid>\db_storage\`.
    fn scan_v4_db_storage_dir(handle: HANDLE) -> (Option<String>, Option<PathBuf>, Option<PathBuf>) {
        let needle = b"\\db_storage\\";
        let mut votes: HashMap<PathBuf, usize> = HashMap::new();

        for (base, size) in enumerate_memory_regions(handle, true) {
            let Some(buf) = read_mem(handle, base, size) else {
                continue;
            };
            for pos in find_all_subslice(&buf, needle) {
                let start = pos.saturating_sub(180);
                let slice = &buf[start..pos + needle.len() - 1];
                let after_nul = slice
                    .iter()
                    .rposition(|&b| b == 0)
                    .map(|p| p + 1)
                    .unwrap_or(0);
                let raw_str = String::from_utf8_lossy(&slice[after_nul..]);
                if let Some(drive_idx) = raw_str.find(":\\")
                    && drive_idx >= 1
                {
                    let db_storage = PathBuf::from(&raw_str[drive_idx - 1..]);
                    if db_storage.exists() {
                        *votes.entry(db_storage).or_insert(0) += 1;
                    }
                }
            }
            if votes.values().copied().sum::<usize>() >= 8 {
                break;
            }
        }

        let db_storage = votes.into_iter().max_by_key(|(_, c)| *c).map(|(p, _)| p);
        let wx_dir = db_storage
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()));
        let wxid = wx_dir.as_ref().and_then(|p| {
            p.file_name().and_then(|s| s.to_str()).map(|s| {
                if let Some((prefix, suffix)) = s.rsplit_once('_')
                    && suffix.len() == 4
                    && suffix.chars().all(|c| c.is_ascii_hexdigit())
                    && !prefix.is_empty()
                {
                    prefix.to_string()
                } else {
                    s.to_string()
                }
            })
        });
        (wxid, wx_dir, db_storage)
    }

    /// Scan `Weixin.exe` (v4) private RW memory for `GetKeyAddrStub`:
    /// `[ptr: 6B + 0x00, 0x00][0x00 * 8][0x20, 0x00 * 7][0x2F, 0x00 * 7]`
    /// then verify candidates in parallel via `verify_db_key_v4` (HMAC-SHA512).
    fn scan_v4_key_universal(handle: HANDLE, page1: &[u8]) -> Option<[u8; 32]> {
        // Tail 24 bytes: 8 zeros + u64(32) + u64(47)
        const STUB_TAIL: [u8; 24] = [
            0, 0, 0, 0, 0, 0, 0, 0,
            0x20, 0, 0, 0, 0, 0, 0, 0,
            0x2F, 0, 0, 0, 0, 0, 0, 0,
        ];

        let mut ptrs: HashSet<usize> = HashSet::new();
        for (base, size) in enumerate_memory_regions(handle, true) {
            let Some(buf) = read_mem(handle, base, size) else {
                continue;
            };
            for pos in find_all_subslice(&buf, &STUB_TAIL) {
                if pos < 8 {
                    continue;
                }
                let ptr_bytes = &buf[pos - 8..pos];
                if ptr_bytes[6] == 0 && ptr_bytes[7] == 0 {
                    let ptr = usize::from_le_bytes(ptr_bytes.try_into().unwrap());
                    if (MIN_USER_PTR..=MAX_USER_PTR).contains(&ptr) {
                        ptrs.insert(ptr);
                    }
                }
            }
        }

        let mut candidates: HashSet<[u8; 32]> = HashSet::new();
        for ptr in ptrs {
            if let Some(kb) = read_mem(handle, ptr, 32)
                && kb.len() == 32
                && kb.iter().any(|&b| b != 0)
            {
                candidates.insert(kb.try_into().unwrap());
            }
        }

        let list: Vec<[u8; 32]> = candidates.into_iter().collect();
        let found = AtomicBool::new(false);
        list.par_iter().find_map_any(|k| {
            if found.load(Ordering::Relaxed) {
                return None;
            }
            if verify_db_key_v4(k, page1) {
                found.store(true, Ordering::Relaxed);
                Some(*k)
            } else {
                None
            }
        })
    }

    /// Collect first 4096 bytes of every encrypted `.db` file under `db_storage`,
    /// deduplicated by 16-byte page-1 salt.
    fn collect_v4_encrypted_db_pages(db_storage: &Path) -> Vec<([u8; 16], Vec<u8>)> {
        let mut by_salt: HashMap<[u8; 16], Vec<u8>> = HashMap::new();
        for entry in walkdir::WalkDir::new(db_storage).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let p = entry.path();
            let is_db = p
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("db"));
            if !is_db {
                continue;
            }
            if let Some(p1) = read_first_page(p)
                && &p1[..16] != SQLITE_HEADER
            {
                let salt: [u8; 16] = p1[..16].try_into().unwrap();
                by_salt.entry(salt).or_insert(p1);
            }
        }
        by_salt.into_iter().collect()
    }

    #[inline]
    fn u64_le(data: &[u8], off: usize) -> u64 {
        if off + 8 <= data.len() {
            u64::from_le_bytes(data[off..off + 8].try_into().unwrap())
        } else {
            0
        }
    }

    /// Extract `(enc_key_32B, optional_embedded_salt_16B)` candidates from decoded ASCII
    /// matching `[xX]'([0-9a-fA-F]{64,192})'`.
    fn extract_x_hex_candidates(buf: &[u8], out: &mut HashSet<([u8; 32], Option<[u8; 16]>)>) {
        let n = buf.len();
        let mut i = 0usize;
        while i + 67 <= n {
            if (buf[i] == b'x' || buf[i] == b'X') && buf[i + 1] == b'\'' {
                let start = i + 2;
                let mut end = start;
                let limit = (start + 192).min(n);
                while end < limit && buf[end].is_ascii_hexdigit() {
                    end += 1;
                }
                let run_len = end - start;
                if run_len >= 64 && end < n && buf[end] == b'\'' {
                    let run = &buf[start..end];
                    let mut offsets = vec![0usize];
                    if run_len > 96 {
                        let mut o = 0usize;
                        while o + 64 <= run_len {
                            offsets.push(o);
                            o += 32;
                        }
                        offsets.push(run_len - 64);
                    }
                    for o in offsets {
                        if o + 64 <= run_len
                            && let Ok(kb) = hex::decode(&run[o..o + 64])
                            && kb.len() == 32
                        {
                            let ek: [u8; 32] = kb.try_into().unwrap();
                            let es = if o + 96 <= run_len {
                                hex::decode(&run[o + 64..o + 96])
                                    .ok()
                                    .and_then(|sb| sb.try_into().ok())
                            } else {
                                None
                            };
                            out.insert((ek, es));
                        }
                    }
                    i = end + 1;
                    continue;
                }
            }
            i += 1;
        }
    }

    /// Read-only Weixin 4.1 / 4.2.x per-DB key scanner:
    /// locates `com.Tencent.WCDB.Config.Cipher` objects in `Weixin.exe` memory,
    /// XOR-decodes each cipher blob, extracts `x'<64hex_enc_key><32hex_salt>'`,
    /// and verifies every candidate against each `.db` file's page 1 via HMAC-SHA512.
    fn scan_v4_config_cipher_keys(
        handle: HANDLE,
        db_pages: &[([u8; 16], Vec<u8>)],
    ) -> HashMap<String, String> {
        const CIPHER_NAME: &[u8] = b"com.Tencent.WCDB.Config.Cipher";
        const XOR_MASK: [u8; 32] = [
            0xd2, 0xc7, 0x44, 0x24, 0x58, 0x02, 0x00, 0x00,
            0x00, 0x48, 0x89, 0x44, 0x24, 0x50, 0x48, 0x8b,
            0x45, 0x00, 0x48, 0x84, 0x4c, 0x24, 0x48, 0x48,
            0x89, 0x44, 0x25, 0x40, 0x48, 0x58, 0x4c, 0x24,
        ];
        const MAX_BLOB_LEN: usize = 1024;

        let mut verified: HashMap<String, String> = HashMap::new();
        if db_pages.is_empty() {
            return verified;
        }

        let regions = enumerate_memory_regions(handle, false);

        // Pass 1: locate all occurrences of `com.Tencent.WCDB.Config.Cipher`
        let mut name_addrs: HashSet<usize> = HashSet::new();
        for &(base, size) in &regions {
            let Some(buf) = read_mem(handle, base, size) else {
                continue;
            };
            for pos in find_all_subslice(&buf, CIPHER_NAME) {
                name_addrs.insert(base + pos);
            }
        }
        if name_addrs.is_empty() {
            return verified;
        }

        let mut pair_patterns: Vec<[u8; 16]> = Vec::with_capacity(name_addrs.len());
        for &addr in &name_addrs {
            let mut pat = [0u8; 16];
            pat[..8].copy_from_slice(&(addr as u64).to_le_bytes());
            pat[8..16].copy_from_slice(&(CIPHER_NAME.len() as u64).to_le_bytes());
            pair_patterns.push(pat);
        }

        // Pass 2: locate `[name_ptr, name_len]` node references -> `config_ptr` -> XOR-decoded blobs
        let mut seen_cfg_ptrs: HashSet<usize> = HashSet::new();
        let mut candidates: HashSet<([u8; 32], Option<[u8; 16]>)> = HashSet::new();

        for &(base, size) in &regions {
            let Some(buf) = read_mem(handle, base, size) else {
                continue;
            };
            for pat in &pair_patterns {
                for pos in find_all_subslice(&buf, pat) {
                    let qaddr = base + pos;
                    if qaddr < 0x10 {
                        continue;
                    }
                    let Some(node) = read_mem(handle, qaddr - 0x10, 0x50) else {
                        continue;
                    };
                    if node.len() < 0x40 {
                        continue;
                    }
                    let n_ptr = u64_le(&node, 0x10) as usize;
                    let n_len = u64_le(&node, 0x18) as usize;
                    if !name_addrs.contains(&n_ptr) || n_len != CIPHER_NAME.len() {
                        continue;
                    }
                    let cfg_ptr = u64_le(&node, 0x28) as usize;
                    if !(MIN_USER_PTR..=MAX_USER_PTR).contains(&cfg_ptr)
                        || !seen_cfg_ptrs.insert(cfg_ptr)
                    {
                        continue;
                    }
                    let Some(obj) = read_mem(handle, cfg_ptr + 0x88, 0x28) else {
                        continue;
                    };
                    if obj.len() < 0x18 {
                        continue;
                    }
                    let data_ptr = u64_le(&obj, 0x8) as usize;
                    let data_len = u64_le(&obj, 0x10) as usize;
                    if data_len == 0
                        || data_len > MAX_BLOB_LEN
                        || !(MIN_USER_PTR..=MAX_USER_PTR).contains(&data_ptr)
                    {
                        continue;
                    }
                    let Some(blob) = read_mem(handle, data_ptr, data_len) else {
                        continue;
                    };
                    if blob.len() != data_len {
                        continue;
                    }
                    let decoded: Vec<u8> = blob
                        .iter()
                        .enumerate()
                        .map(|(idx, &b)| b ^ XOR_MASK[idx % XOR_MASK.len()])
                        .collect();
                    extract_x_hex_candidates(&decoded, &mut candidates);
                }
            }
        }

        // Verify candidates against every encrypted DB page 1 (HMAC-SHA512)
        for (salt, p1) in db_pages {
            let salt_hex = hex::encode(salt);
            if verified.contains_key(&salt_hex) {
                continue;
            }
            // Fast path: match embedded salt first
            let mut matched = None;
            for (ek, es) in &candidates {
                if es.as_ref() == Some(salt) && verify_raw_enc_key_v4(ek, p1) {
                    matched = Some(*ek);
                    break;
                }
            }
            // Fallback: try any candidate regardless of embedded salt
            if matched.is_none() {
                for (ek, _) in &candidates {
                    if verify_raw_enc_key_v4(ek, p1) {
                        matched = Some(*ek);
                        break;
                    }
                }
            }
            if let Some(ek) = matched {
                verified.insert(salt_hex, hex::encode(ek));
            }
        }

        // Fallback for Weixin 4.0.x: scan raw ASCII `x'<64hex><32hex>'` directly in memory
        if verified.len() < db_pages.len() {
            let mut raw_cands: HashSet<([u8; 32], Option<[u8; 16]>)> = HashSet::new();
            for &(base, size) in &regions {
                let Some(buf) = read_mem(handle, base, size) else {
                    continue;
                };
                extract_x_hex_candidates(&buf, &mut raw_cands);
            }
            for (salt, p1) in db_pages {
                let salt_hex = hex::encode(salt);
                if verified.contains_key(&salt_hex) {
                    continue;
                }
                for (ek, es) in &raw_cands {
                    if (es.is_none() || es.as_ref() == Some(salt))
                        && verify_raw_enc_key_v4(ek, p1)
                    {
                        verified.insert(salt_hex, hex::encode(ek));
                        break;
                    }
                }
            }
        }

        verified
    }

    fn extract_version_from_path(path: &str) -> String {
        // Matches WeChat v3 `[3.9.12.55]\WeChatWin.dll` or v4 `4.0.x.x\Weixin.dll`
        for seg in path.split(['\\', '/']) {
            let trimmed = seg.trim_matches(|c| c == '[' || c == ']');
            let parts: Vec<&str> = trimmed.split('.').collect();
            if parts.len() >= 3
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
            {
                return trimmed.to_string();
            }
        }
        String::new()
    }

    fn read_wechat_v4_files_root() -> Option<PathBuf> {
        if let Some(raw) = read_reg_sz(r"Software\Tencent\Weixin", "FileSavePath") {
            let p = PathBuf::from(&raw).join("xwechat_files");
            if p.exists() {
                return Some(p);
            }
            let p2 = PathBuf::from(&raw);
            if p2.exists() {
                return Some(p2);
            }
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let cand = PathBuf::from(profile).join("Documents").join("xwechat_files");
            if cand.exists() {
                return Some(cand);
            }
        }
        None
    }

    pub fn detect_env() -> DetectedWeChatEnv {
        let mut env = DetectedWeChatEnv::default();
        if let Some(root) = read_wechat_v3_files_root() {
            env.data_root = root.display().to_string();
        } else if let Some(root) = read_wechat_v4_files_root() {
            env.data_root = root.display().to_string();
        }

        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap != INVALID_HANDLE_VALUE {
                let mut pe: PROCESSENTRY32W = zeroed();
                pe.dwSize = size_of::<PROCESSENTRY32W>() as u32;
                if Process32FirstW(snap, &mut pe) != 0 {
                    loop {
                        let pname = utf16_nul_to_string(&pe.szExeFile);
                        let lower = pname.to_lowercase();
                        let family = if lower == "wechat.exe" {
                            Some(WeChatVersion::V3)
                        } else if lower == "weixin.exe" {
                            Some(WeChatVersion::V4)
                        } else {
                            None
                        };
                        if let Some(vf) = family {
                            let pid = pe.th32ProcessID;
                            let dll_name = match vf {
                                WeChatVersion::V3 => "WeChatWin.dll",
                                WeChatVersion::V4 => "Weixin.dll",
                            };
                            let exe_mod = find_module(pid, &pname);
                            let dll_mod = find_module(pid, dll_name);
                            if vf == WeChatVersion::V4 && dll_mod.is_none() && env.running {
                                if Process32NextW(snap, &mut pe) == 0 {
                                    break;
                                }
                                continue;
                            }
                            let dll_path = dll_mod
                                .as_ref()
                                .map(|m| m.exe_path.clone())
                                .unwrap_or_default();
                            let exe_path = exe_mod
                                .as_ref()
                                .map(|m| m.exe_path.clone())
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| dll_path.clone());
                            let ver = extract_version_from_path(&dll_path);
                            let ver = if ver.is_empty() {
                                extract_version_from_path(&exe_path)
                            } else {
                                ver
                            };

                            env.running = true;
                            env.pid = Some(pid);
                            env.process_name = pname;
                            env.version_family = Some(vf);
                            env.version_str = ver;
                            env.exe_path = exe_path;
                            env.dll_path = dll_path;
                            if vf == WeChatVersion::V4
                                && let Some(r4) = read_wechat_v4_files_root()
                            {
                                env.data_root = r4.display().to_string();
                            }
                            if dll_mod.is_some() {
                                break;
                            }
                        }
                        if Process32NextW(snap, &mut pe) == 0 {
                            break;
                        }
                    }
                }
                CloseHandle(snap);
            }
        }

        // If WeChat isn't running, try registry install path as fallback
        if env.exe_path.is_empty() {
            if let Some(inst) = read_reg_sz(r"Software\Tencent\WeChat", "InstallPath") {
                env.exe_path = Path::new(&inst).join("WeChat.exe").display().to_string();
                env.version_family = Some(WeChatVersion::V3);
            } else if let Some(inst) = read_reg_sz(r"Software\Tencent\Weixin", "InstallPath") {
                env.exe_path = Path::new(&inst).join("Weixin.exe").display().to_string();
                env.version_family = Some(WeChatVersion::V4);
            }
        }
        env
    }

    pub fn discover(version_list_path: Option<&Path>) -> Result<Vec<WeChatProcessInfo>> {
        let offsets_map = version_list_path.and_then(|p| load_version_offsets(p).ok());
        let v3_files_root = read_wechat_v3_files_root();
        let mut found = Vec::new();

        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return Err(WxError::Io(std::io::Error::last_os_error()));
            }
            let mut pe: PROCESSENTRY32W = zeroed();
            pe.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut pe) != 0 {
                loop {
                    let pname = utf16_nul_to_string(&pe.szExeFile);
                    let family = if pname.eq_ignore_ascii_case("WeChat.exe") {
                        Some(WeChatVersion::V3)
                    } else if pname.eq_ignore_ascii_case("Weixin.exe") {
                        Some(WeChatVersion::V4)
                    } else {
                        None
                    };

                    if let Some(version_family) = family {
                        let pid = pe.th32ProcessID;
                        let dll_name = match version_family {
                            WeChatVersion::V3 => "WeChatWin.dll",
                            WeChatVersion::V4 => "Weixin.dll",
                        };
                        let mod_info =
                            find_module(pid, dll_name).or_else(|| find_module(pid, &pname));
                        let exe_path = mod_info
                            .as_ref()
                            .map(|m| m.exe_path.clone())
                            .unwrap_or_default();

                        let mut info = WeChatProcessInfo {
                            pid,
                            process_name: pname,
                            version_family,
                            exe_path,
                            wx_dir: None,
                            db_src_dir: None,
                            wxid: None,
                            nickname: None,
                            mobile: None,
                            account: None,
                            key_hex: None,
                            key_verified: false,
                            per_db_keys: HashMap::new(),
                        };

                        let hproc = OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, 0, pid);
                        if !hproc.is_null() {
                            match version_family {
                                WeChatVersion::V3 => {
                                    // 1. Auto-discover wxid + exact account directory from memory / registry
                                    let (mem_wxid, mem_dir) = scan_v3_wxid_and_dir(hproc);
                                    info.wxid = mem_wxid.clone();

                                    let acct_dir = mem_dir.or_else(|| {
                                        if let (Some(root), Some(wxid)) =
                                            (&v3_files_root, &mem_wxid)
                                        {
                                            let p = root.join(wxid);
                                            if p.exists() {
                                                return Some(p);
                                            }
                                        }
                                        None
                                    });

                                    if let Some(ref d) = acct_dir {
                                        info.wx_dir = Some(d.display().to_string());
                                        let msg_dir = d.join("Msg");
                                        if msg_dir.exists() {
                                            info.db_src_dir = Some(msg_dir.display().to_string());
                                        }
                                    }

                                    let micro_page1 = acct_dir
                                        .as_ref()
                                        .and_then(|d| read_first_page(&d.join("Msg").join("MicroMsg.db")));

                                    // 2A. Fast path via version_list.json offsets
                                    if let (Some(dll), Some(omap)) = (&mod_info, &offsets_map) {
                                        for (ver, offs) in omap {
                                            if info.exe_path.contains(ver) && offs.len() >= 5 {
                                                if offs[0] > 0 {
                                                    info.nickname = read_cstr(hproc, dll.base + offs[0] as usize, 64);
                                                }
                                                if offs[1] > 0 {
                                                    info.account = read_cstr(hproc, dll.base + offs[1] as usize, 64);
                                                }
                                                if offs[2] > 0 {
                                                    info.mobile = read_cstr(hproc, dll.base + offs[2] as usize, 32);
                                                }
                                                if offs[4] > 0
                                                    && let Some(pb) = read_mem(hproc, dll.base + offs[4] as usize, 8)
                                                    && pb.len() == 8
                                                {
                                                    let key_ptr = usize::from_le_bytes(pb.try_into().unwrap());
                                                    if let Some(kb) = read_mem(hproc, key_ptr, 32)
                                                        && kb.len() == 32
                                                    {
                                                        let arr: [u8; 32] = kb.try_into().unwrap();
                                                        let ok = micro_page1
                                                            .as_deref()
                                                            .map(|p1| verify_db_key_v3(&arr, p1))
                                                            .unwrap_or(false);
                                                        if ok {
                                                            info.key_hex = Some(hex::encode(arr));
                                                            info.key_verified = true;
                                                        }
                                                    }
                                                }
                                                break;
                                            }
                                        }
                                    }

                                    // 2B. Universal fallback: pattern scan WeChatWin.dll + HMAC-SHA1 verify
                                    if !info.key_verified
                                        && let (Some(dll), Some(p1)) =
                                            (&mod_info, &micro_page1)
                                        && let Some(k) = scan_v3_key_universal(hproc, dll, p1)
                                    {
                                        info.key_hex = Some(hex::encode(k));
                                        info.key_verified = true;
                                    }
                                }
                                WeChatVersion::V4 => {
                                    // 1. Auto-discover `db_storage` & `wxid` (also filters out helper/renderer processes)
                                    let (wxid, wx_dir, db_storage) = scan_v4_db_storage_dir(hproc);
                                    info.wxid = wxid;
                                    info.wx_dir = wx_dir.map(|p| p.display().to_string());
                                    if let Some(ref dbs) = db_storage {
                                        info.db_src_dir = Some(dbs.display().to_string());

                                        // 2A. Weixin 4.1 / 4.2.x (Config.Cipher XOR scan) + 4.0.x (`x'<96hex>'` fallback)
                                        let db_pages = collect_v4_encrypted_db_pages(dbs);
                                        let per_db = scan_v4_config_cipher_keys(hproc, &db_pages);
                                        if !per_db.is_empty() {
                                            info.key_hex = Some(format!("per-db:{}", per_db.len()));
                                            info.key_verified = true;
                                            info.per_db_keys = per_db;
                                        } else {
                                            // 2B. Legacy Weixin 4.0.0 single-key pointer stub fallback
                                            let oracle = [
                                                dbs.join("head_image").join("head_image.db"),
                                                dbs.join("contact").join("contact.db"),
                                                dbs.join("favorite").join("favorite_fts.db"),
                                                dbs.join("session").join("session.db"),
                                            ]
                                            .into_iter()
                                            .find_map(|p| read_first_page(&p));

                                            if let Some(p1) = oracle
                                                && let Some(k) = scan_v4_key_universal(hproc, &p1)
                                            {
                                                info.key_hex = Some(hex::encode(k));
                                                info.key_verified = true;
                                            }
                                        }
                                    }
                                }
                            }
                            CloseHandle(hproc);
                        }

                        found.push(info);
                    }

                    if Process32NextW(snap, &mut pe) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        Ok(found)
    }
}
