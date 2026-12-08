//! Platform diagnostics: SEH crash handler (`SetUnhandledExceptionFilter`), panic JSON hook,
//! zero-idle-UI-wakeup hang watchdog, parent console attachment, and tray process perf probe.

use crate::ipc::find_tray_ipc_window;
use crate::paths;
use crate::process::find_controller_window;
use crate::window::wm::WM_TIMER;
use newborg_core::diagnostics::{
    hang_check_wait, redact_user_paths, BusyInterval, HangAction, HangCheckWait, HangDetectorPolicy,
    PerfSample, ReportWriter, UtcTimestamp,
};
use std::cell::Cell;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, FILETIME, HMODULE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, WriteFile, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, FILE_SHARE_READ,
};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::Diagnostics::Debug::{
    SetUnhandledExceptionFilter, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
};
use windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::SystemInformation::GetSystemTime;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetProcessHandleCount, GetProcessTimes, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime;
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

// ---------------------------------------------------------------------------
// Preallocated, zero-heap-allocation SEH crash handler (crash-*.json)
// ---------------------------------------------------------------------------

struct CrashConfig {
    dir_utf16: [u16; 320],
    dir_len: usize,
    process_ascii: [u8; 64],
    process_len: usize,
    version_ascii: [u8; 32],
    version_len: usize,
    pid: u32,
}

static CRASH_CONFIG: OnceLock<CrashConfig> = OnceLock::new();
static CRASH_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

/// Preallocates crash metadata, ensures `reports_dir` exists, and installs the process-wide
/// `SetUnhandledExceptionFilter` handler. Safe to call once near process startup.
pub fn install_crash_handler(reports_dir: &Path, process_name: &str) {
    let _ = std::fs::create_dir_all(reports_dir);

    let mut dir_utf16 = [0u16; 320];
    let mut dir_len = 0usize;
    for unit in reports_dir.as_os_str().encode_wide() {
        if dir_len + 1 >= dir_utf16.len() {
            break;
        }
        dir_utf16[dir_len] = unit;
        dir_len += 1;
    }
    // Strip trailing separators so we always append exactly one `\`.
    while dir_len > 0 && (dir_utf16[dir_len - 1] == b'\\' as u16 || dir_utf16[dir_len - 1] == b'/' as u16) {
        dir_len -= 1;
    }

    let mut process_ascii = [0u8; 64];
    let process_len = copy_ascii_sanitized(process_name, &mut process_ascii);
    let mut version_ascii = [0u8; 32];
    let version_len = copy_ascii_sanitized(newborg_core::VERSION, &mut version_ascii);
    // SAFETY: GetCurrentProcessId has no preconditions.
    let pid = unsafe { GetCurrentProcessId() };

    let _ = CRASH_CONFIG.set(CrashConfig {
        dir_utf16,
        dir_len,
        process_ascii,
        process_len,
        version_ascii,
        version_len,
        pid,
    });

    // SAFETY: `unhandled_exception_filter` has the exact `LPTOP_LEVEL_EXCEPTION_FILTER` ABI and
    // uses only preallocated static config + stack buffers with a re-entrancy guard.
    unsafe {
        let _ = SetUnhandledExceptionFilter(Some(unhandled_exception_filter));
    }
}

fn copy_ascii_sanitized(src: &str, dst: &mut [u8]) -> usize {
    let mut n = 0usize;
    for b in src.bytes() {
        if n >= dst.len() {
            break;
        }
        dst[n] = if b.is_ascii_graphic() || b == b' ' { b } else { b'?' };
        n += 1;
    }
    n
}

struct StackBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> StackBuf<N> {
    const fn new() -> Self {
        Self { buf: [0u8; N], len: 0 }
    }

    fn as_slice(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    fn push_byte(&mut self, b: u8) {
        if self.len < N {
            self.buf[self.len] = b;
            self.len += 1;
        }
    }

    fn push_bytes(&mut self, s: &[u8]) {
        for &b in s {
            self.push_byte(b);
        }
    }

    fn push_json_str(&mut self, s: &[u8]) {
        self.push_byte(b'"');
        for &b in s {
            match b {
                b'"' => self.push_bytes(b"\\\""),
                b'\\' => self.push_bytes(b"\\\\"),
                0x20..=0x7E => self.push_byte(b),
                _ => self.push_byte(b'?'),
            }
        }
        self.push_byte(b'"');
    }

    fn push_u32_dec(&mut self, mut v: u32) {
        let mut tmp = [0u8; 10];
        let mut i = 0usize;
        if v == 0 {
            self.push_byte(b'0');
            return;
        }
        while v > 0 && i < tmp.len() {
            tmp[i] = b'0' + (v % 10) as u8;
            v /= 10;
            i += 1;
        }
        while i > 0 {
            i -= 1;
            self.push_byte(tmp[i]);
        }
    }

    fn push_dec_padded(&mut self, mut v: u32, digits: usize) {
        let mut tmp = [b'0'; 8];
        let d = digits.min(tmp.len());
        for i in (0..d).rev() {
            tmp[i] = b'0' + (v % 10) as u8;
            v /= 10;
        }
        self.push_bytes(&tmp[..d]);
    }

    fn push_hex(&mut self, v: usize, digits: usize) {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        self.push_bytes(b"0x");
        let d = digits.min(16);
        for shift in (0..d).rev() {
            let nib = (v >> (shift * 4)) & 0xF;
            self.push_byte(HEX[nib]);
        }
    }
}

struct WideBuf<const N: usize> {
    buf: [u16; N],
    len: usize,
}

impl<const N: usize> WideBuf<N> {
    const fn new() -> Self {
        Self { buf: [0u16; N], len: 0 }
    }

    fn push_u16(&mut self, u: u16) {
        if self.len + 1 < N {
            self.buf[self.len] = u;
            self.len += 1;
        }
    }

    fn push_slice(&mut self, s: &[u16]) {
        for &u in s {
            self.push_u16(u);
        }
    }

    fn push_ascii(&mut self, s: &[u8]) {
        for &b in s {
            self.push_u16(u16::from(b));
        }
    }

    fn push_dec_padded(&mut self, mut v: u32, digits: usize) {
        let mut tmp = [b'0'; 8];
        let d = digits.min(tmp.len());
        for i in (0..d).rev() {
            tmp[i] = b'0' + (v % 10) as u8;
            v /= 10;
        }
        self.push_ascii(&tmp[..d]);
    }

    fn finish_pcwstr(&mut self) -> PCWSTR {
        self.buf[self.len] = 0;
        PCWSTR(self.buf.as_ptr())
    }
}

unsafe extern "system" fn unhandled_exception_filter(info: *const EXCEPTION_POINTERS) -> i32 {
    if CRASH_IN_PROGRESS.swap(true, Ordering::SeqCst) {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let Some(cfg) = CRASH_CONFIG.get() else {
        return EXCEPTION_CONTINUE_SEARCH;
    };
    if cfg.dir_len == 0 {
        return EXCEPTION_CONTINUE_SEARCH;
    }

    let (code, addr) = if !info.is_null() {
        // SAFETY: `info` was provided by the Windows SEH dispatcher; null-checked above.
        let rec = unsafe { (*info).ExceptionRecord };
        if !rec.is_null() {
            // SAFETY: `rec` is non-null and owned by the SEH dispatcher for this call.
            unsafe { ((*rec).ExceptionCode.0 as u32, (*rec).ExceptionAddress as usize) }
        } else {
            (0u32, 0usize)
        }
    } else {
        (0u32, 0usize)
    };

    // Resolve module basename + offset relative to module base (stack buffers only).
    let mut mod_name = [0u8; 128];
    let mut mod_name_len = 0usize;
    let mut mod_offset = 0usize;
    if addr != 0 {
        let mut hmod = HMODULE::default();
        // SAFETY: querying module handle by address with UNCHANGED_REFCOUNT; no refcount leak.
        let ok = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                PCWSTR(addr as *const u16),
                &mut hmod,
            )
        }
        .is_ok();
        if ok && !hmod.0.is_null() {
            let base = hmod.0 as usize;
            mod_offset = addr.saturating_sub(base);
            let mut wide_mod = [0u16; 260];
            // SAFETY: `wide_mod` is a writable stack buffer; `hmod` is valid for this call.
            let got = unsafe { GetModuleFileNameW(Some(hmod), &mut wide_mod) } as usize;
            let got = got.min(wide_mod.len());
            let mut start = 0usize;
            for (i, &u) in wide_mod[..got].iter().enumerate() {
                if u == b'\\' as u16 || u == b'/' as u16 {
                    start = i + 1;
                }
            }
            for &u in &wide_mod[start..got] {
                if mod_name_len >= mod_name.len() {
                    break;
                }
                mod_name[mod_name_len] = if u < 128 && (u as u8).is_ascii_graphic() { u as u8 } else { b'?' };
                mod_name_len += 1;
            }
        }
    }
    if mod_name_len == 0 {
        let unk = b"unknown";
        mod_name[..unk.len()].copy_from_slice(unk);
        mod_name_len = unk.len();
    }

    // SAFETY: GetSystemTime returns current UTC time with no heap allocation.
    let st = unsafe { GetSystemTime() };

    let mut path = WideBuf::<512>::new();
    path.push_slice(&cfg.dir_utf16[..cfg.dir_len]);
    path.push_ascii(b"\\crash-");
    path.push_dec_padded(u32::from(st.wYear), 4);
    path.push_dec_padded(u32::from(st.wMonth), 2);
    path.push_dec_padded(u32::from(st.wDay), 2);
    path.push_ascii(b"T");
    path.push_dec_padded(u32::from(st.wHour), 2);
    path.push_dec_padded(u32::from(st.wMinute), 2);
    path.push_dec_padded(u32::from(st.wSecond), 2);
    path.push_ascii(b".");
    path.push_dec_padded(u32::from(st.wMilliseconds), 3);
    path.push_ascii(b"Z.json");
    let pcwstr = path.finish_pcwstr();

    let mut json = StackBuf::<2048>::new();
    json.push_bytes(b"{\n  \"kind\": \"crash\",\n  \"time\": \"");
    json.push_dec_padded(u32::from(st.wYear), 4);
    json.push_byte(b'-');
    json.push_dec_padded(u32::from(st.wMonth), 2);
    json.push_byte(b'-');
    json.push_dec_padded(u32::from(st.wDay), 2);
    json.push_byte(b'T');
    json.push_dec_padded(u32::from(st.wHour), 2);
    json.push_byte(b':');
    json.push_dec_padded(u32::from(st.wMinute), 2);
    json.push_byte(b':');
    json.push_dec_padded(u32::from(st.wSecond), 2);
    json.push_byte(b'.');
    json.push_dec_padded(u32::from(st.wMilliseconds), 3);
    json.push_bytes(b"Z\",\n  \"appVersion\": ");
    json.push_json_str(&cfg.version_ascii[..cfg.version_len]);
    json.push_bytes(b",\n  \"process\": ");
    json.push_json_str(&cfg.process_ascii[..cfg.process_len]);
    json.push_bytes(b",\n  \"pid\": ");
    json.push_u32_dec(cfg.pid);
    json.push_bytes(b",\n  \"exceptionCode\": \"");
    json.push_hex(code as usize, 8);
    json.push_bytes(b"\",\n  \"exceptionAddress\": \"");
    json.push_hex(addr, std::mem::size_of::<usize>() * 2);
    json.push_bytes(b"\",\n  \"module\": ");
    json.push_json_str(&mod_name[..mod_name_len]);
    json.push_bytes(b",\n  \"moduleOffset\": \"");
    json.push_hex(mod_offset, 8);
    json.push_bytes(b"\"\n}\n");

    // SAFETY: `pcwstr` is NUL-terminated UTF-16 on the stack; writing the stack JSON slice with
    // raw Win32 file I/O (zero heap allocation) and closing the handle before returning.
    unsafe {
        if let Ok(handle) = CreateFileW(
            pcwstr,
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_READ,
            None,
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) {
            let mut written = 0u32;
            let _ = WriteFile(handle, Some(json.as_slice()), Some(&mut written), None);
            let _ = CloseHandle(handle);
        }
    }

    EXCEPTION_CONTINUE_SEARCH
}

// ---------------------------------------------------------------------------
// Panic hook (panic-*.json) shared by tray and settings processes
// ---------------------------------------------------------------------------

thread_local! {
    static IN_PANIC_HOOK: Cell<bool> = const { Cell::new(false) };
}

/// Installs a panic hook that writes `panic-<UTC basic>.json` under `logs/reports/` (with
/// rotation), and optionally logs to the `log` facade. Re-entrancy guarded.
pub fn install_panic_hook(process_name: &'static str, also_log: bool) {
    std::panic::set_hook(Box::new(move |info| {
        let already = IN_PANIC_HOOK.with(|c| {
            let prev = c.get();
            c.set(true);
            prev
        });
        if already {
            return;
        }
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
            .unwrap_or("<non-string panic>");
        let location = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        if also_log {
            // The log file is shared like the reports: never write the profile user name.
            let payload = redact_user_paths(payload);
            match location.as_deref().map(redact_user_paths) {
                Some(loc) => log::error!("PANIC at {loc}: {payload}"),
                None => log::error!("PANIC: {payload}"),
            }
        }
        // `write_panic_report` redacts payload, location, thread name and backtrace.
        let ts = UtcTimestamp::now();
        // SAFETY: GetCurrentProcessId has no preconditions.
        let pid = unsafe { GetCurrentProcessId() };
        let thread_name = std::thread::current().name().unwrap_or("unnamed").to_string();
        let bt = std::backtrace::Backtrace::capture().to_string();
        let bt_opt = (!bt.is_empty() && bt != "disabled backtrace").then(|| truncate_utf8(&bt, 16 * 1024));
        let writer = ReportWriter::new(paths::reports_dir());
        let _ = writer.write_panic_report(
            process_name,
            pid,
            payload,
            location.as_deref(),
            &thread_name,
            bt_opt.as_deref(),
            ts,
        );

        IN_PANIC_HOOK.with(|c| c.set(false));
    }));
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n…[truncated]", &s[..end])
}

// ---------------------------------------------------------------------------
// Hang watchdog (background checker that parks while idle, zero idle UI wakeups, unbiased uptime)
// ---------------------------------------------------------------------------

static BUSY_SINCE_MS: AtomicU64 = AtomicU64::new(0);
/// Messages started by the UI loop (so the checker knows whether it was quiet since last time).
static ENTER_SEQ: AtomicU64 = AtomicU64::new(0);
/// The checker sleeps without a timeout and must be woken by the next message start.
static CHECKER_PARKED: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct CheckerSignal {
    stop: bool,
    wake: bool,
}

static CHECKER_SIGNAL: Mutex<CheckerSignal> = Mutex::new(CheckerSignal { stop: false, wake: false });
static CHECKER_CV: Condvar = Condvar::new();

fn checker_signal() -> std::sync::MutexGuard<'static, CheckerSignal> {
    CHECKER_SIGNAL.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}
static LAST_COMPLETED_START_MS: AtomicU64 = AtomicU64::new(0);
static LAST_COMPLETED_END_MS: AtomicU64 = AtomicU64::new(0);
static LAST_MSG: AtomicU32 = AtomicU32::new(0);
static LAST_WPARAM: AtomicUsize = AtomicUsize::new(0);
static MODAL_DEPTH: AtomicU32 = AtomicU32::new(0);

/// Monotonic milliseconds excluding system sleep/hibernate (`QueryUnbiasedInterruptTime`).
/// Always returns `>= 1` so `0` unambiguously means "idle".
fn unbiased_uptime_ms() -> u64 {
    let mut ticks_100ns = 0u64;
    // SAFETY: valid out-pointer; QueryUnbiasedInterruptTime reads kernel unbiased tick counter.
    let ok = unsafe { QueryUnbiasedInterruptTime(&mut ticks_100ns).as_bool() };
    if ok {
        (ticks_100ns / 10_000).max(1)
    } else {
        crate::util::now_ms().max(1)
    }
}

/// Called by [`crate::window::run_message_loop`] immediately after `GetMessageW` returns a message.
///
/// Costs two atomic stores and one atomic swap. Only the first message after the checker parked
/// pays a mutex + condvar notify, to wake it (at most once per idle period).
pub(crate) fn note_message_enter(msg: u32, wparam: usize) {
    LAST_MSG.store(msg, Ordering::Relaxed);
    LAST_WPARAM.store(wparam, Ordering::Relaxed);
    ENTER_SEQ.fetch_add(1, Ordering::SeqCst);
    if MODAL_DEPTH.load(Ordering::Relaxed) == 0 {
        BUSY_SINCE_MS.store(unbiased_uptime_ms(), Ordering::SeqCst);
        // SeqCst pairs with the checker's `CHECKER_PARKED.store(true)` + re-check: either it
        // sees this message, or this swap sees it parked and wakes it.
        if CHECKER_PARKED.swap(false, Ordering::SeqCst) {
            checker_signal().wake = true;
            CHECKER_CV.notify_one();
        }
    }
}

/// Called by [`crate::window::run_message_loop`] right after `DispatchMessageW` finishes.
pub(crate) fn note_message_leave() {
    let start = BUSY_SINCE_MS.swap(0, Ordering::AcqRel);
    if start != 0 {
        let end = unbiased_uptime_ms();
        LAST_COMPLETED_START_MS.store(start, Ordering::Relaxed);
        LAST_COMPLETED_END_MS.store(end, Ordering::Release);
    }
}

/// RAII guard pausing hang measurement while a synchronous Win32 modal UI loop (popup menu,
/// Keep/Revert dialog, MessageBox, file picker) waits for user input.
pub(crate) struct ModalScope;

impl ModalScope {
    pub(crate) fn enter() -> Self {
        MODAL_DEPTH.fetch_add(1, Ordering::AcqRel);
        BUSY_SINCE_MS.store(0, Ordering::Release);
        Self
    }
}

impl Drop for ModalScope {
    fn drop(&mut self) {
        MODAL_DEPTH.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Background hang monitor for the tray UI thread (#49). One per process.
///
/// The checker thread never posts to or wakes the UI thread. It follows
/// [`hang_check_wait`]: while a message is being processed it sleeps until that message would
/// cross the 2 s threshold, while a hang is open it checks every second, and once the UI thread
/// has been idle and quiet for a full check it parks with no timeout until the next message
/// starts (no idle wake-ups). Gaps > 2 s while processing a message write
/// `hang-<UTC basic>.json` into `logs/reports/`.
pub struct HangWatchdog {
    thread: Option<JoinHandle<()>>,
}

impl HangWatchdog {
    pub fn start(reports_dir: PathBuf, process_name: &'static str) -> Self {
        *checker_signal() = CheckerSignal::default();
        let thread = thread::Builder::new()
            .name("newborg-hang-watchdog".into())
            .spawn(move || run_hang_watchdog_loop(reports_dir, process_name))
            .ok();
        Self { thread }
    }
}

impl Drop for HangWatchdog {
    fn drop(&mut self) {
        checker_signal().stop = true;
        CHECKER_CV.notify_all();
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

/// Sleeps as scheduled. Returns false when the watchdog is stopping.
fn checker_wait(wait: HangCheckWait, last_seq: u64) -> bool {
    match wait {
        HangCheckWait::After(secs) => {
            let timeout = Duration::from_secs_f64(secs.clamp(0.0, 3_600.0));
            let guard = checker_signal();
            let (guard, _) = CHECKER_CV
                .wait_timeout_while(guard, timeout, |s| !s.stop)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            !guard.stop
        }
        HangCheckWait::UntilActivity => {
            CHECKER_PARKED.store(true, Ordering::SeqCst);
            // A message that started before PARKED was visible did not wake us: look again.
            if BUSY_SINCE_MS.load(Ordering::SeqCst) != 0 || ENTER_SEQ.load(Ordering::SeqCst) != last_seq {
                CHECKER_PARKED.store(false, Ordering::SeqCst);
                return !checker_signal().stop;
            }
            let guard = checker_signal();
            let mut guard = CHECKER_CV
                .wait_while(guard, |s| !s.wake && !s.stop)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.wake = false;
            CHECKER_PARKED.store(false, Ordering::SeqCst);
            !guard.stop
        }
    }
}

fn run_hang_watchdog_loop(reports_dir: PathBuf, process_name: &'static str) {
    let mut policy = HangDetectorPolicy::default();
    let writer = ReportWriter::new(reports_dir);
    // SAFETY: GetCurrentProcessId has no preconditions.
    let pid = unsafe { GetCurrentProcessId() };
    let mut last_seq = 0u64;

    loop {
        let seq = ENTER_SEQ.load(Ordering::SeqCst);
        let activity = seq != last_seq;
        last_seq = seq;

        let busy_ms = BUSY_SINCE_MS.load(Ordering::SeqCst);
        let busy_since = (busy_ms != 0).then(|| busy_ms as f64 / 1_000.0);
        let end_ms = LAST_COMPLETED_END_MS.load(Ordering::Acquire);
        let start_ms = LAST_COMPLETED_START_MS.load(Ordering::Relaxed);
        let last_completed = (start_ms != 0 && end_ms >= start_ms)
            .then(|| BusyInterval::new(start_ms as f64 / 1_000.0, end_ms as f64 / 1_000.0));
        let now_secs = unbiased_uptime_ms() as f64 / 1_000.0;

        let actions = policy.evaluate(busy_since, last_completed, now_secs);
        let wait = hang_check_wait(&policy, busy_since, activity, now_secs);
        let last_msg = LAST_MSG.load(Ordering::Relaxed);
        let last_wparam = LAST_WPARAM.load(Ordering::Relaxed);

        for action in actions {
            let ts = UtcTimestamp::now();
            let timer_id = (last_msg == WM_TIMER).then_some(last_wparam as u64);
            let (phase, duration_secs) = match action {
                HangAction::HangStarted { duration_secs, .. } => {
                    log::error!(
                        "UI thread hang detected: busy {duration_secs:.1} s (msg=0x{last_msg:04X} wparam=0x{last_wparam:X})"
                    );
                    ("started", duration_secs)
                }
                HangAction::HangEnded { duration_secs } => {
                    log::error!(
                        "UI thread hang ended after {duration_secs:.1} s (msg=0x{last_msg:04X} wparam=0x{last_wparam:X})"
                    );
                    ("ended", duration_secs)
                }
            };
            let _ = writer.write_hang_report(
                process_name,
                pid,
                phase,
                duration_secs,
                last_msg,
                last_wparam,
                timer_id,
                ts,
            );
        }
        if !checker_wait(wait, last_seq) {
            break;
        }
    }
}

// ---------------------------------------------------------------------------
// Developer CLI platform helpers (console attach + tray perf probe)
// ---------------------------------------------------------------------------

/// Attaches a GUI-subsystem process to its parent console (if any) so CLI flags print cleanly
/// when run from PowerShell or cmd.exe without clobbering redirected stdout/stderr pipes.
pub fn attach_parent_console() {
    // SAFETY: AttachConsole(ATTACH_PARENT_PROCESS) fails harmlessly if there is no parent console
    // or if already attached.
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

/// PID of the running tray process, discovered from its IPC or controller window.
pub fn find_tray_pid() -> Option<u32> {
    let hwnd = find_tray_ipc_window().or_else(find_controller_window)?;
    let mut pid = 0u32;
    // SAFETY: valid out-pointer; GetWindowThreadProcessId tolerates stale handles.
    unsafe { GetWindowThreadProcessId(hwnd.raw(), Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

/// Samples CPU times (`GetProcessTimes`), memory (`GetProcessMemoryInfo`), and handle count
/// (`GetProcessHandleCount`) of `pid`.
pub fn sample_process_perf(pid: u32) -> Result<PerfSample, String> {
    // SAFETY: limited query right is sufficient for GetProcessTimes, GetProcessMemoryInfo, and
    // GetProcessHandleCount; handle is closed before returning.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        .map_err(|e| format!("OpenProcess({pid}) failed: {e}"))?;

    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: valid out-pointers and live process handle.
    let times_res = unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) };

    let mut mem = PROCESS_MEMORY_COUNTERS_EX {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: `PROCESS_MEMORY_COUNTERS_EX` is layout-compatible with `PROCESS_MEMORY_COUNTERS`
    // prefix and its `cb` matches the struct size as documented by MSDN.
    let mem_res = unsafe {
        GetProcessMemoryInfo(
            handle,
            (&mut mem as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            mem.cb,
        )
    };

    let mut handle_count = 0u32;
    // SAFETY: valid out-pointer and live process handle.
    let _ = unsafe { GetProcessHandleCount(handle, &mut handle_count) };

    // SAFETY: closing the handle opened above.
    let _ = unsafe { CloseHandle(handle) };

    times_res.map_err(|e| format!("GetProcessTimes failed: {e}"))?;
    mem_res.map_err(|e| format!("GetProcessMemoryInfo failed: {e}"))?;

    Ok(PerfSample {
        kernel_100ns: filetime_to_u64(kernel),
        user_100ns: filetime_to_u64(user),
        working_set_bytes: mem.WorkingSetSize as u64,
        private_bytes: mem.PrivateUsage as u64,
        pagefile_bytes: mem.PagefileUsage as u64,
        handle_count,
    })
}
