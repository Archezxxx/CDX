use crate::{
    profiles::{shell_open, Result, HIDE_CONSOLE},
    wide,
};
use std::{
    env,
    ffi::c_void,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    core::GUID,
    Win32::{
        Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE, LPARAM},
        System::{
            Com::{
                CoAllowSetForegroundWindow, CoCreateInstance, CoInitializeEx, CoUninitialize,
                CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED,
            },
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
                KEYEVENTF_KEYUP, VK_CONTROL, VK_LWIN, VK_MENU, VK_Q, VK_RWIN, VK_SHIFT,
            },
            WindowsAndMessaging::{
                AllowSetForegroundWindow, EnumWindows, GetForegroundWindow, GetWindow,
                GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
                SetForegroundWindow, ShowWindowAsync, GW_OWNER, SW_RESTORE,
            },
        },
    },
};

pub struct Desktop {
    app_id: String,
    location: String,
}

impl Desktop {
    pub fn discover() -> Result<Self> {
        let shell = PathBuf::from(env::var_os("SystemRoot").ok_or("Не найден каталог Windows.")?)
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let mut cmd = Command::new(shell).creation_flags(HIDE_CONSOLE)
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "$p=Get-AppxPackage -Name OpenAI.Codex | Select-Object -First 1; if($p){ $p.PackageFamilyName; $p.InstallLocation; Get-StartApps | Where-Object { $_.AppID.StartsWith($p.PackageFamilyName + '!') } | Select-Object -First 1 -ExpandProperty AppID }"])
            .stdout(Stdio::piped()).stderr(Stdio::null()).spawn()
            .map_err(|_| "Не удалось найти Codex Desktop.")?;
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            if cmd
                .try_wait()
                .map_err(|_| "Не удалось найти Codex Desktop.")?
                .is_some()
            {
                break;
            }
            if Instant::now() >= until {
                let _ = cmd.kill();
                let _ = cmd.wait();
                return Err("Windows не смог найти Codex Desktop вовремя.".into());
            }
            thread::sleep(Duration::from_millis(50));
        }
        let out = cmd
            .wait_with_output()
            .map_err(|_| "Не удалось найти Codex Desktop.")?;
        let raw = String::from_utf8_lossy(&out.stdout);
        let mut lines = raw.lines().map(str::trim).filter(|s| !s.is_empty());
        let family = lines
            .next()
            .filter(|s| s.starts_with("OpenAI.Codex_"))
            .ok_or("Установите Codex Desktop из Microsoft Store.")?;
        let path = lines
            .next()
            .filter(|s| PathBuf::from(s).is_absolute())
            .ok_or("Не найден каталог Codex Desktop.")?;
        let app_id = lines
            .next()
            .filter(|id| id.starts_with(family) && id.as_bytes().get(family.len()) == Some(&b'!'))
            .map_or_else(|| format!("{family}!App"), str::to_owned);
        Ok(Self {
            app_id,
            location: format!("{}\\", path.trim_end_matches('\\').to_lowercase()),
        })
    }

    pub fn close(&self) -> Result<bool> {
        if self.processes()?.is_empty() {
            return Ok(false);
        }
        let (window, pid) = match self.window()? {
            Some(found) => found,
            None => {
                self.open()?;
                self.window()?
                    .ok_or("Не удалось открыть окно Codex для выхода. Вход сохранён.")?
            }
        };
        // X can hide the Electron window yet leave the owner and its auth state alive.
        // Ctrl+Q is the desktop app's own, graceful Quit command on Windows.
        request_quit(window, pid)?;
        let until = Instant::now() + Duration::from_secs(20);
        while Instant::now() < until {
            if self.processes()?.is_empty() {
                return Ok(true);
            }
            thread::sleep(Duration::from_millis(160));
        }
        // Closing can leave a background instance even though its window is gone.
        // Reopen the unchanged account before reporting that we cannot switch safely.
        if self.window()?.is_none() {
            if self.open().is_err() {
                return Err(
                    "Фоновый процесс Codex не завершился, а окно не открылось. Вход сохранён."
                        .into(),
                );
            }
        }
        Err("Codex ещё запущен. Завершите работу через Ctrl+Q и повторите переключение.".into())
    }

    fn processes(&self) -> Result<Vec<u32>> {
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return Err("Windows не смог проверить процессы Codex.".into());
            }
            let mut entry = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut pids = Vec::new();
            if Process32FirstW(snapshot, &mut entry) != 0 {
                loop {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    if ["ChatGPT.exe", "Codex.exe"]
                        .iter()
                        .any(|n| name.eq_ignore_ascii_case(n))
                    {
                        let process =
                            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32ProcessID);
                        if !process.is_null() {
                            let mut image = [0u16; 1024];
                            let mut size = image.len() as u32;
                            let available = QueryFullProcessImageNameW(
                                process,
                                0,
                                image.as_mut_ptr(),
                                &mut size,
                            );
                            CloseHandle(process);
                            if available != 0
                                && String::from_utf16_lossy(&image[..size as usize])
                                    .to_lowercase()
                                    .starts_with(&self.location)
                            {
                                pids.push(entry.th32ProcessID);
                            }
                        }
                    }
                    if Process32NextW(snapshot, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snapshot);
            Ok(pids)
        }
    }

    fn window(&self) -> Result<Option<(HWND, u32)>> {
        Ok(find_window(&self.processes()?))
    }

    fn wait_for_window(&self, timeout: Duration) -> Result<bool> {
        let until = Instant::now() + timeout;
        loop {
            if let Some((window, pid)) = self.window()? {
                unsafe {
                    if IsIconic(window) != 0 {
                        ShowWindowAsync(window, SW_RESTORE);
                    }
                    AllowSetForegroundWindow(pid);
                    SetForegroundWindow(window);
                }
                return Ok(true);
            }
            if Instant::now() >= until {
                return Ok(false);
            }
            thread::sleep(Duration::from_millis(180));
        }
    }

    pub fn open(&self) -> Result<()> {
        if self.activate() && self.wait_for_window(Duration::from_secs(8))? {
            return Ok(());
        }
        // Explorer can retry Store activation when the first process only bootstraps or exits.
        let shell_target = format!("shell:AppsFolder\\{}", self.app_id);
        if shell_open(&shell_target, None).is_ok()
            && self.wait_for_window(Duration::from_secs(12))?
        {
            return Ok(());
        }
        Err("Windows не показал окно Codex Desktop после запуска.".into())
    }

    fn activate(&self) -> bool {
        const CLASS_ID: GUID = GUID::from_u128(0x45ba127d_10a8_46ea_8ab7_56ea9078943c);
        const INTERFACE_ID: GUID = GUID::from_u128(0x2e941141_7f97_4756_ba1d_9decde894a3d);
        #[repr(C)]
        struct ActivateVtbl {
            query: usize,
            add_ref: usize,
            release: unsafe extern "system" fn(*mut c_void) -> u32,
            activate: unsafe extern "system" fn(
                *mut c_void,
                *const u16,
                *const u16,
                u32,
                *mut u32,
            ) -> i32,
        }
        unsafe {
            if CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32) < 0 {
                return false;
            }
            let mut pointer: *mut c_void = null_mut();
            let hr = CoCreateInstance(
                &CLASS_ID,
                null_mut(),
                CLSCTX_LOCAL_SERVER,
                &INTERFACE_ID,
                &mut pointer,
            );
            let mut pid = 0;
            let ok = if hr >= 0 && !pointer.is_null() {
                let table = &**(pointer as *const *const ActivateVtbl);
                CoAllowSetForegroundWindow(pointer, null());
                let app_id = wide(&self.app_id);
                let result = (table.activate)(pointer, app_id.as_ptr(), null(), 0, &mut pid);
                (table.release)(pointer);
                result >= 0 && pid != 0
            } else {
                false
            };
            CoUninitialize();
            ok
        }
    }
}

fn find_window(pids: &[u32]) -> Option<(HWND, u32)> {
    struct Search<'a> {
        pids: &'a [u32],
        found: Option<(HWND, u32)>,
    }
    unsafe extern "system" fn find(window: HWND, data: LPARAM) -> i32 {
        let search = &mut *(data as *mut Search<'_>);
        if IsWindowVisible(window) == 0
            || !GetWindow(window, GW_OWNER).is_null()
            || GetWindowTextLengthW(window) == 0
        {
            return 1;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(window, &mut pid);
        if search.pids.contains(&pid) {
            search.found = Some((window, pid));
            return 0;
        }
        1
    }
    let mut search = Search { pids, found: None };
    if !pids.is_empty() {
        unsafe {
            EnumWindows(Some(find), &mut search as *mut Search<'_> as LPARAM);
        }
    }
    search.found
}

fn request_quit(window: HWND, pid: u32) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(3);
    unsafe {
        if IsIconic(window) != 0 {
            ShowWindowAsync(window, SW_RESTORE);
        }
        SetForegroundWindow(window);
        loop {
            let foreground = GetForegroundWindow();
            let mut active_pid = 0;
            if !foreground.is_null() {
                GetWindowThreadProcessId(foreground, &mut active_pid);
            }
            let keys_are_up = [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN, VK_Q]
                .iter()
                .all(|&key| GetAsyncKeyState(key as i32) >= 0);
            if active_pid == pid && keys_are_up && GetForegroundWindow() == foreground {
                let key_event = |key, flags| INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: key,
                            dwFlags: flags,
                            ..Default::default()
                        },
                    },
                };
                let keys = [
                    key_event(VK_CONTROL, 0),
                    key_event(VK_Q, 0),
                    key_event(VK_Q, KEYEVENTF_KEYUP),
                    key_event(VK_CONTROL, KEYEVENTF_KEYUP),
                ];
                let sent = SendInput(keys.len() as u32, keys.as_ptr(), size_of::<INPUT>() as i32);
                if sent == keys.len() as u32 {
                    return Ok(());
                }
                if sent > 0 {
                    let releases = [
                        key_event(VK_Q, KEYEVENTF_KEYUP),
                        key_event(VK_CONTROL, KEYEVENTF_KEYUP),
                    ];
                    SendInput(
                        releases.len() as u32,
                        releases.as_ptr(),
                        size_of::<INPUT>() as i32,
                    );
                }
                break;
            }
            if Instant::now() >= until {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
    Err("Не удалось передать Codex команду выхода. Завершите его через Ctrl+Q и повторите.".into())
}

#[cfg(test)]
mod tests {
    use super::{find_window, request_quit, Desktop};
    use std::{
        env, thread,
        time::{Duration, Instant},
    };

    #[test]
    #[ignore = "requires Codex Desktop installed in an interactive Windows session"]
    fn store_activation_shows_codex_window() {
        Desktop::discover().unwrap().open().unwrap();
    }

    #[test]
    #[ignore = "requires the explicitly supplied PID of a disposable, isolated Codex window"]
    fn quit_closes_disposable_desktop_process() {
        let pid = env::var("CDX_TEST_DISPOSABLE_CODEX_PID")
            .expect("set only for an isolated test instance")
            .parse::<u32>()
            .unwrap();
        let desktop = Desktop::discover().unwrap();
        assert!(desktop.processes().unwrap().contains(&pid));
        let (window, owner) = find_window(&[pid]).expect("isolated window");
        request_quit(window, owner).unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        while desktop.processes().unwrap().contains(&pid) && Instant::now() < until {
            thread::sleep(Duration::from_millis(160));
        }
        assert!(
            !desktop.processes().unwrap().contains(&pid),
            "quit must exit the process, not just hide its window"
        );
    }
}
