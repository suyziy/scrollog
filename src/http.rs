//! Minimal WinHTTP POST JSON client (Windows only, no external crates).

use anyhow::{anyhow, bail, Result};

pub struct Url {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

pub fn parse_url(u: &str) -> Result<Url> {
    let trimmed = u.trim();
    let (scheme, rest) = trimmed
        .split_once("://")
        .ok_or_else(|| anyhow!("无效的 URL（缺少 scheme）"))?;
    let secure = match scheme.to_ascii_lowercase().as_str() {
        "http" => false,
        "https" => true,
        other => bail!("不支持的 URL 协议: {other}"),
    };
    let (authority, path) = match rest.find(|c| c == '/' || c == '?') {
        Some(i) => {
            let p = &rest[i..];
            let p = if p.starts_with('?') { format!("/{p}") } else { p.to_string() };
            (&rest[..i], p)
        }
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        bail!("无效的 URL（缺少主机名）");
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
            (h.to_string(), p.parse::<u16>().map_err(|_| anyhow!("无效端口"))?)
        }
        _ => (authority.to_string(), if secure { 443 } else { 80 }),
    };
    if host.is_empty() {
        bail!("无效的 URL（缺少主机名）");
    }
    Ok(Url { secure, host, port, path })
}

#[cfg(windows)]
mod win {
    use super::{parse_url, Result};
    use anyhow::{anyhow, bail};
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    type Handle = *mut c_void;
    type Bool = i32;
    type Dword = u32;
    type Lpcwstr = *const u16;

    const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: Dword = 0;
    const WINHTTP_FLAG_SECURE: Dword = 0x0080_0000;
    const WINHTTP_QUERY_STATUS_CODE: Dword = 19;
    const WINHTTP_QUERY_FLAG_NUMBER: Dword = 0x2000_0000;
    const ERROR_INSUFFICIENT_BUFFER: i32 = 122;

    #[link(name = "winhttp")]
    unsafe extern "system" {
        fn WinHttpOpen(
            psz_agent_w: Lpcwstr,
            dw_access_type: Dword,
            psz_proxy_w: Lpcwstr,
            psz_proxy_bypass_w: Lpcwstr,
            dw_flags: Dword,
        ) -> Handle;
        fn WinHttpConnect(h_session: Handle, pswz_server_name: Lpcwstr, n_server_port: u16, dw_reserved: Dword) -> Handle;
        fn WinHttpOpenRequest(
            h_connect: Handle,
            pwsz_verb: Lpcwstr,
            pwsz_object_name: Lpcwstr,
            pwsz_version: Lpcwstr,
            pwsz_referrer: Lpcwstr,
            ppwsz_accept_types: *const Lpcwstr,
            dw_flags: Dword,
        ) -> Handle;
        fn WinHttpSendRequest(
            h_request: Handle,
            lpsz_headers: Lpcwstr,
            dw_headers_length: Dword,
            lp_optional: *const c_void,
            dw_optional_length: Dword,
            dw_total_length: Dword,
            dw_context: usize,
        ) -> Bool;
        fn WinHttpReceiveResponse(h_request: Handle, lp_reserved: *mut c_void) -> Bool;
        fn WinHttpQueryHeaders(
            h_request: Handle,
            dw_info_level: Dword,
            pwsz_name: Lpcwstr,
            lp_buffer: *mut c_void,
            lpdw_buffer_length: *mut Dword,
            lpdw_index: *mut Dword,
        ) -> Bool;
        fn WinHttpReadData(h_request: Handle, lp_buffer: *mut c_void, dw_number_of_bytes_to_read: Dword, lpdw_number_of_bytes_read: *mut Dword) -> Bool;
        fn WinHttpCloseHandle(h_internet: Handle) -> Bool;
        fn WinHttpSetTimeouts(h_internet: Handle, n_resolve_timeout: i32, n_connect_timeout: i32, n_send_timeout: i32, n_receive_timeout: i32) -> Bool;
    }

    struct Guard(Handle);
    impl Drop for Guard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    pub fn post_json(url: &str, extra_headers: &[String], body: &str, receive_timeout_ms: i32) -> Result<(u16, String)> {
        let u = parse_url(url)?;
        let agent = wide("scrollog-agent-memory/0.1");
        let session = unsafe { WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, std::ptr::null(), std::ptr::null(), 0) };
        if session.is_null() {
            bail!("WinHttpOpen 失败: {}", std::io::Error::last_os_error());
        }
        let session = Guard(session);
        unsafe {
            WinHttpSetTimeouts(session.0, 8000, 8000, 30000, receive_timeout_ms);
        }
        let host = wide(&u.host);
        let connect = unsafe { WinHttpConnect(session.0, host.as_ptr(), u.port, 0) };
        if connect.is_null() {
            bail!("无法连接到嵌入服务主机 {}: {}", u.host, std::io::Error::last_os_error());
        }
        let connect = Guard(connect);
        let verb = wide("POST");
        let path = wide(&u.path);
        let flags = if u.secure { WINHTTP_FLAG_SECURE } else { 0 };
        let request = unsafe { WinHttpOpenRequest(connect.0, verb.as_ptr(), path.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), flags) };
        if request.is_null() {
            bail!("WinHttpOpenRequest 失败: {}", std::io::Error::last_os_error());
        }
        let request = Guard(request);
        let mut headers = String::from("Content-Type: application/json\r\nAccept: application/json\r\nConnection: close\r\n");
        for h in extra_headers {
            headers.push_str(h.trim_end_matches("\r\n"));
            headers.push_str("\r\n");
        }
        let headers_w = wide(&headers);
        let body_bytes = body.as_bytes();
        let ok = unsafe {
            WinHttpSendRequest(
                request.0,
                headers_w.as_ptr(),
                Dword::MAX,
                body_bytes.as_ptr() as *const c_void,
                body_bytes.len() as Dword,
                body_bytes.len() as Dword,
                0,
            )
        };
        if ok == 0 {
            bail!("发送嵌入请求失败: {}", std::io::Error::last_os_error());
        }
        let ok = unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) };
        if ok == 0 {
            bail!("等待嵌入服务响应失败: {}", std::io::Error::last_os_error());
        }
        // Status code.
        let mut status: Dword = 0;
        let mut len: Dword = 4;
        let mut index: Dword = 0;
        let ok = unsafe {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                &mut status as *mut Dword as *mut c_void,
                &mut len,
                &mut index,
            )
        };
        if ok == 0 {
            bail!("无法读取嵌入服务响应状态: {}", std::io::Error::last_os_error());
        }
        let mut out: Vec<u8> = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let mut read: Dword = 0;
            let ok = unsafe { WinHttpReadData(request.0, buf.as_mut_ptr() as *mut c_void, buf.len() as Dword, &mut read) };
            if ok == 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(ERROR_INSUFFICIENT_BUFFER) {
                    continue;
                }
                return Err(anyhow!("读取嵌入服务响应失败: {err}"));
            }
            if read == 0 {
                break;
            }
            out.extend_from_slice(&buf[..read as usize]);
            if out.len() > 64 * 1024 * 1024 {
                bail!("嵌入服务响应过大（>64MB）");
            }
        }
        Ok((status as u16, String::from_utf8_lossy(&out).to_string()))
    }
}

#[cfg(not(windows))]
mod win {
    use anyhow::{bail, Result};
    pub fn post_json(_url: &str, _extra_headers: &[String], _body: &str, _receive_timeout_ms: i32) -> Result<(u16, String)> {
        bail!("嵌入 HTTP 客户端目前仅支持 Windows（WinHTTP）")
    }
}

/// POST a JSON body and return (HTTP status, response text).
pub fn post_json(url: &str, extra_headers: &[String], body: &str, receive_timeout_ms: i32) -> Result<(u16, String)> {
    win::post_json(url, extra_headers, body, receive_timeout_ms)
}

#[allow(dead_code)]
pub fn redact_url(u: &str) -> String {
    match parse_url(u) {
        Ok(p) => format!("{}://{}{}", if p.secure { "https" } else { "http" }, p.host, p.path),
        Err(_) => "<invalid-url>".to_string(),
    }
}
