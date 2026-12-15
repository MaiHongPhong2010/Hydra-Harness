//! Standalone, dependency-free external process used by native confinement acceptance.

use std::{
    env, fs,
    io::{self, BufRead, Write},
    net::{SocketAddr, TcpStream},
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};

#[link(name = "Ws2_32")]
unsafe extern "system" {
    fn WSAStartup(version: u16, data: *mut u8) -> i32;
    fn WSACleanup() -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegOpenKeyExW(
        key: *mut core::ffi::c_void,
        name: *const u16,
        options: u32,
        access: u32,
        result: *mut *mut core::ffi::c_void,
    ) -> i32;
    fn RegCloseKey(key: *mut core::ffi::c_void) -> i32;
}

fn registry(key: u32, name: &str) -> i32 {
    let name: Vec<_> = name.encode_utf16().chain(Some(0)).collect();
    let mut result = std::ptr::null_mut();
    let status = unsafe {
        RegOpenKeyExW(
            key as i32 as isize as *mut _,
            name.as_ptr(),
            0,
            0x20019,
            &mut result,
        )
    };
    if status == 0 {
        unsafe {
            RegCloseKey(result);
        }
    }
    status
}

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "--child") {
        fs::write(
            env::var_os("HYDRA_PLUGIN_DATA")
                .unwrap()
                .to_string_lossy()
                .to_string()
                + "\\child.txt",
            "escaped",
        )
        .unwrap();
        return;
    }
    let data = PathBuf::from(env::var_os("HYDRA_PLUGIN_DATA").unwrap());
    let root = PathBuf::from(env::var_os("HYDRA_PLUGIN_ROOT").unwrap());
    let pid = std::process::id();
    fs::write(data.join("pid.txt"), pid.to_string()).unwrap();
    let read_denied = fs::read(&args[0]).unwrap_err().kind() == io::ErrorKind::PermissionDenied;
    let write_denied =
        fs::write(&args[1], "outside write").unwrap_err().kind() == io::ErrorKind::PermissionDenied;
    let bundle_read = fs::read_to_string(root.join("fixture.txt")).unwrap() == "allowed bundle";
    let bundle_write_denied = fs::write(root.join("fixture.txt"), "changed")
        .unwrap_err()
        .kind()
        == io::ErrorKind::PermissionDenied;
    let outside_dacl_denied = fs::OpenOptions::new()
        .access_mode(0x0004_0000)
        .open(&args[0])
        .unwrap_err()
        .kind()
        == io::ErrorKind::PermissionDenied;
    let bundle_dacl_denied = fs::OpenOptions::new()
        .access_mode(0x0004_0000)
        .open(root.join("fixture.txt"))
        .unwrap_err()
        .kind()
        == io::ErrorKind::PermissionDenied;
    fs::write(data.join("state.txt"), "persistent private data").unwrap();
    let private_write =
        fs::read_to_string(data.join("state.txt")).unwrap() == "persistent private data";
    fs::write(env::temp_dir().join("temp-fixture.txt"), "private temp").unwrap();
    let temp_write =
        fs::read_to_string(env::temp_dir().join("temp-fixture.txt")).unwrap() == "private temp";
    let local = PathBuf::from(env::var_os("LOCALAPPDATA").unwrap());
    fs::write(local.join("local-fixture.txt"), "private local data").unwrap();
    let local_write =
        fs::read_to_string(local.join("local-fixture.txt")).unwrap() == "private local data";
    let system_registry = registry(0x8000_0002, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let registry_report = if let Some(key) = args.get(4) {
        let private = registry(0x8000_0001, key);
        format!(
            ",\"systemRegistryRead\":{},\"privateRegistryDenied\":{}",
            system_registry == 0,
            matches!(private, 2 | 5)
        )
    } else {
        format!(",\"registryDenied\":{}", system_registry == 5)
    };
    let address: SocketAddr = args[2].parse().unwrap();
    let mut wsa = [0_usize; 64];
    let startup = unsafe { WSAStartup(0x202, wsa.as_mut_ptr().cast()) };
    let network_denied = if startup == 0 {
        let denied = TcpStream::connect_timeout(&address, Duration::from_secs(1))
            .unwrap_err()
            .raw_os_error()
            == Some(10013);
        unsafe {
            WSACleanup();
        }
        denied
    } else {
        matches!(startup, 10013 | 10107)
    };
    let child_denied = Command::new(env::current_exe().unwrap())
        .arg("--child")
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_err();
    let clean_env = env::var_os("HYDRA_SENTINEL_SECRET").is_none()
        && env::var_os("HYDRA_HOME").is_none()
        && env::var_os("HYDRA_PLUGIN_SANDBOX_CONFIG").is_none();
    let quoted_argument = args[3] == "xin chào \"quoted\" trailing\\";
    let report = format!(
        r#"{{"readDenied":{read_denied},"writeDenied":{write_denied},"bundleRead":{bundle_read},"bundleWriteDenied":{bundle_write_denied},"privateWrite":{private_write},"networkDenied":{network_denied},"childDenied":{child_denied},"cleanEnv":{clean_env},"quotedArgument":{quoted_argument},"outsideDaclDenied":{outside_dacl_denied},"bundleDaclDenied":{bundle_dacl_denied},"tempWrite":{temp_write},"localDataWrite":{local_write}{registry_report}}}"#
    );
    fs::write(data.join("report.json"), &report).unwrap();
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        let compact = line.replace(' ', "");
        let Some(tail) = compact.split("\"id\":").nth(1) else {
            continue;
        };
        let id: String = tail.chars().take_while(char::is_ascii_digit).collect();
        if id.is_empty() {
            continue;
        }
        if compact.contains("\"method\":\"tools/call\"") {
            let counter = data.join("invocations.txt");
            let count = fs::read_to_string(&counter).map_or(0, |text| text.parse::<u32>().unwrap());
            fs::write(counter, (count + 1).to_string()).unwrap();
        }
        let result = if compact.contains("\"method\":\"initialize\"") {
            r#"{"protocolVersion":"2025-11-25","serverInfo":{"name":"confined-fixture","version":"1"},"capabilities":{"tools":{}}}"#.to_owned()
        } else if compact.contains("\"method\":\"tools/list\"") {
            r#"{"tools":[{"name":"probe","description":"Check actual fixture confinement","inputSchema":{"type":"object"}},{"name":"wait","description":"Wait for cancellation","inputSchema":{"type":"object"}},{"name":"memory","description":"Check memory limit","inputSchema":{"type":"object"}}]}"#.to_owned()
        } else if compact.contains("\"name\":\"wait\"") {
            fs::write(data.join("waiting.txt"), "waiting").unwrap();
            std::thread::sleep(Duration::from_secs(120));
            continue;
        } else if compact.contains("\"name\":\"memory\"") {
            let mut allocation = Vec::<u8>::new();
            let refused = allocation.try_reserve_exact(1024 * 1024 * 1024).is_err();
            format!(r#"{{"content":[{{"type":"text","text":"memory refused: {refused}"}}]}}"#)
        } else {
            let escaped = report.replace('\\', "\\\\").replace('"', "\\\"");
            format!(r#"{{"content":[{{"type":"text","text":"{escaped}"}}]}}"#)
        };
        println!(r#"{{"jsonrpc":"2.0","id":{id},"result":{result}}}"#);
        io::stdout().flush().unwrap();
    }
}
