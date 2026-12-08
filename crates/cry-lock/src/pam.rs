//! Password check through PAM (libpam, linked directly).

use std::ffi::{c_char, c_int, c_void, CStr, CString};

const PAM_SUCCESS: c_int = 0;
const PAM_BUF_ERR: c_int = 5;
const PAM_CONV_ERR: c_int = 19;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;

#[repr(C)]
struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

#[repr(C)]
struct PamConv {
    conv: extern "C" fn(c_int, *mut *const PamMessage, *mut *mut PamResponse, *mut c_void) -> c_int,
    appdata_ptr: *mut c_void,
}

#[link(name = "pam")]
extern "C" {
    fn pam_start(service: *const c_char, user: *const c_char, conv: *const PamConv, pamh: *mut *mut c_void) -> c_int;
    fn pam_authenticate(pamh: *mut c_void, flags: c_int) -> c_int;
    fn pam_end(pamh: *mut c_void, status: c_int) -> c_int;
    fn pam_strerror(pamh: *mut c_void, errnum: c_int) -> *const c_char;
}

/// What the conversation callback can see.
struct Talk {
    password: CString,
    /// error / info text from PAM modules (e.g. faillock's "account locked")
    messages: Vec<String>,
}

/// PAM calls this with prompts; we answer password prompts with the password.
/// Responses must be malloc'd: PAM frees them.
extern "C" fn converse(n: c_int, msgs: *mut *const PamMessage, resp: *mut *mut PamResponse, data: *mut c_void) -> c_int {
    if n <= 0 || msgs.is_null() || resp.is_null() || data.is_null() {
        return PAM_CONV_ERR;
    }
    let talk = unsafe { &mut *(data as *mut Talk) };
    let out = unsafe { libc::calloc(n as usize, std::mem::size_of::<PamResponse>()) as *mut PamResponse };
    if out.is_null() {
        return PAM_BUF_ERR;
    }
    for i in 0..n as usize {
        let m = unsafe { &**msgs.add(i) };
        let text = if m.msg.is_null() { String::new() } else { unsafe { CStr::from_ptr(m.msg) }.to_string_lossy().into_owned() };
        match m.msg_style {
            PAM_PROMPT_ECHO_OFF | PAM_PROMPT_ECHO_ON => {
                let p = unsafe { libc::strdup(talk.password.as_ptr()) };
                if p.is_null() {
                    unsafe { free_responses(out, i) };
                    return PAM_BUF_ERR;
                }
                unsafe { (*out.add(i)).resp = p };
            }
            PAM_ERROR_MSG | PAM_TEXT_INFO => {
                if !text.trim().is_empty() {
                    talk.messages.push(text.trim().to_string());
                }
            }
            _ => {
                unsafe { free_responses(out, i) };
                return PAM_CONV_ERR;
            }
        }
    }
    unsafe { *resp = out };
    PAM_SUCCESS
}

unsafe fn free_responses(out: *mut PamResponse, n: usize) {
    for i in 0..n {
        let r = (*out.add(i)).resp;
        if !r.is_null() {
            libc::memset(r as *mut c_void, 0, libc::strlen(r));
            libc::free(r as *mut c_void);
        }
    }
    libc::free(out as *mut c_void);
}

/// The PAM service: /etc/pam.d/cry-lock if it exists, else swaylock's, else login.
pub fn service() -> &'static str {
    ["cry-lock", "swaylock", "login"].into_iter().find(|s| std::path::Path::new("/etc/pam.d").join(s).exists()).unwrap_or("login")
}

/// Check `password` for `user`. The password is wiped afterwards.
pub fn authenticate(user: &str, mut password: Vec<u8>) -> Result<(), String> {
    let pw = CString::new(password.clone()).map_err(|_| "password contains a NUL byte".to_string());
    wipe(&mut password);
    let pw = pw?;
    let mut talk = Talk { password: pw, messages: vec![] };
    let conv = PamConv { conv: converse, appdata_ptr: &mut talk as *mut Talk as *mut c_void };
    let svc = CString::new(service()).unwrap();
    let usr = CString::new(user).map_err(|_| "bad user name".to_string())?;
    let mut h: *mut c_void = std::ptr::null_mut();
    let r = unsafe { pam_start(svc.as_ptr(), usr.as_ptr(), &conv, &mut h) };
    if r != PAM_SUCCESS {
        wipe_c(&mut talk.password);
        return Err(format!("PAM could not start ({r})"));
    }
    let r = unsafe { pam_authenticate(h, 0) };
    let err = if r == PAM_SUCCESS {
        None
    } else {
        let s = unsafe { pam_strerror(h, r) };
        Some(if s.is_null() { format!("error {r}") } else { unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned() })
    };
    unsafe { pam_end(h, r) };
    wipe_c(&mut talk.password);
    match err {
        None => Ok(()),
        Some(e) => Err(if talk.messages.is_empty() { e } else { talk.messages.join(" · ") }),
    }
}

pub fn wipe(v: &mut [u8]) {
    for b in v.iter_mut() {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
}

fn wipe_c(c: &mut CString) {
    let mut bytes = std::mem::take(c).into_bytes_with_nul();
    wipe(&mut bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The conversation answers password prompts and collects messages,
    /// without touching real PAM (no failed logins get counted).
    #[test]
    fn conversation() {
        let mut talk = Talk { password: CString::new("hunter2").unwrap(), messages: vec![] };
        let p1 = CString::new("Password: ").unwrap();
        let p2 = CString::new("The account is locked due to 3 failed logins.").unwrap();
        let m = [PamMessage { msg_style: PAM_PROMPT_ECHO_OFF, msg: p1.as_ptr() }, PamMessage { msg_style: PAM_ERROR_MSG, msg: p2.as_ptr() }];
        let mut ptrs: Vec<*const PamMessage> = m.iter().map(|x| x as *const _).collect();
        let mut resp: *mut PamResponse = std::ptr::null_mut();
        let r = converse(2, ptrs.as_mut_ptr(), &mut resp, &mut talk as *mut Talk as *mut c_void);
        assert_eq!(r, PAM_SUCCESS);
        let answer = unsafe { CStr::from_ptr((*resp).resp) }.to_str().unwrap().to_string();
        assert_eq!(answer, "hunter2");
        assert!(unsafe { (*resp.add(1)).resp.is_null() });
        assert_eq!(talk.messages, vec!["The account is locked due to 3 failed logins."]);
        unsafe { free_responses(resp, 2) };
        // unknown styles are refused
        let bad = PamMessage { msg_style: 99, msg: p1.as_ptr() };
        let mut bp = [&bad as *const PamMessage];
        assert_eq!(converse(1, bp.as_mut_ptr(), &mut resp, &mut talk as *mut Talk as *mut c_void), PAM_CONV_ERR);
        let mut v = b"secret".to_vec();
        wipe(&mut v);
        assert!(v.iter().all(|b| *b == 0));
    }
}
