//! Fixed-argv local lark-cli double with profile-owned account state and device authorization.

use std::{
    env, fs,
    io::{self, Write},
    path::Path,
    process, thread,
    time::Duration,
};

fn read(root: &Path, name: &str) -> String {
    fs::read_to_string(root.join(name)).unwrap_or_default()
}

fn wait(root: &Path, mode: &str, expected: &str) {
    fs::write(root.join("feishu-fixture-pid"), process::id().to_string()).unwrap();
    fs::write(root.join("feishu-fixture-offered"), "ready").unwrap();
    if mode == expected {
        while !root.join("feishu-fixture-release").is_file() {
            thread::sleep(Duration::from_millis(10));
        }
    }
}

fn main() {
    let root = env::current_dir().unwrap();
    let args = env::args().skip(1).collect::<Vec<_>>();
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("feishu-fixture-calls"))
        .unwrap();
    writeln!(log, "{}", args.join(" ")).unwrap();
    let mode = read(&root, "feishu-fixture-mode");
    let mode = mode.trim();
    if args == ["auth", "status", "--verify", "--json"] {
        match read(&root, "feishu-fixture-state").trim() {
            "connected" => println!(
                r#"{{"appId":"cli_fixture_app","identities":{{"user":{{"status":"valid","available":true,"verified":true,"userName":"Fixture User","openId":"PRIVATE_EXPECTED_OPEN_ID"}}}}}}"#
            ),
            "other-user" => println!(
                r#"{{"appId":"cli_fixture_app","identities":{{"user":{{"status":"valid","available":true,"verified":true,"userName":"Actual Other User","openId":"PRIVATE_OTHER_OPEN_ID"}}}}}}"#
            ),
            "signed-out" => println!(
                r#"{{"appId":"cli_fixture_app","identities":{{"user":{{"status":"missing","available":false,"openId":"PRIVATE_STALE_OPEN_ID"}}}}}}"#
            ),
            "unverified" => println!(
                r#"{{"appId":"cli_fixture_app","identities":{{"user":{{"status":"valid","available":true,"verified":false,"openId":"PRIVATE_EXPECTED_OPEN_ID"}}}}}}"#
            ),
            _ => {
                eprintln!(r#"{{"ok":false,"error":{{"subtype":"not_configured"}}}}"#);
                process::exit(1);
            }
        }
        return;
    }
    if args == ["config", "init", "--new"] {
        eprintln!("https://accounts.feishu.cn/fixture-setup");
        io::stderr().flush().unwrap();
        wait(&root, mode, "hold-config");
        fs::write(root.join("feishu-fixture-state"), "signed-out").unwrap();
        return;
    }
    if args == ["auth", "login", "--json"] {
        println!(
            r#"{{"event":"device_authorization","verification_uri_complete":"https://accounts.feishu.cn/fixture-login"}}"#
        );
        io::stdout().flush().unwrap();
        wait(&root, mode, "hold-login");
        if mode == "fail-login" {
            eprintln!("PRIVATE_VENDOR_FAILURE_MUST_NOT_ENTER_PUBLIC_HISTORY");
            process::exit(7);
        }
        if mode == "no-complete" {
            return;
        }
        let missing = if mode == "exit3" {
            r#"["missing.fixture.scope"]"#
        } else {
            "[]"
        };
        println!(
            r#"{{"event":"authorization_complete","user_open_id":"PRIVATE_EXPECTED_OPEN_ID","missing":{missing}}}"#
        );
        fs::write(
            root.join("feishu-fixture-state"),
            if mode == "mismatch" {
                "other-user"
            } else {
                "connected"
            },
        )
        .unwrap();
        if mode == "exit3" {
            process::exit(3);
        }
        return;
    }
    if args == ["auth", "logout", "--json"] {
        fs::write(root.join("feishu-fixture-state"), "signed-out").unwrap();
        println!("{{}}");
        return;
    }
    process::exit(91);
}
