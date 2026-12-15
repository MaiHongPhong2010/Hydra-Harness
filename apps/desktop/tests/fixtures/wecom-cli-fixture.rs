//! Local WeCom command double with fixed argv and profile-owned authorization state.

use std::{
    env, fs,
    io::{self, Write},
    path::Path,
    process, thread,
    time::Duration,
};

fn read(path: &Path, name: &str) -> String {
    fs::read_to_string(path.join(name)).unwrap_or_default()
}

fn main() {
    let root = env::current_dir().unwrap();
    let args = env::args().skip(1).collect::<Vec<_>>();
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("wecom-fixture-calls"))
        .unwrap();
    writeln!(log, "{}", args.join(" ")).unwrap();
    if args == ["auth", "show"] {
        match read(&root, "wecom-fixture-state").trim() {
            "authorized" => println!("Status: authorized\nBot ID: fixture-bot-123"),
            "invalid" => println!("Status: unknown"),
            _ => println!("Status: unauthorized\nBot ID: stale-private-bot"),
        }
        return;
    }
    if args != ["auth", "init", "--noninteractive", "--no-browser"] {
        process::exit(91);
    }
    fs::write(root.join("wecom-fixture-pid"), process::id().to_string()).unwrap();
    let mode = read(&root, "wecom-fixture-mode");
    if mode.trim() == "fail" {
        eprintln!("PRIVATE_VENDOR_FAILURE_MUST_NOT_ENTER_PUBLIC_HISTORY");
        process::exit(7);
    }
    if mode.trim() == "unsafe" {
        println!("https://other.example.test/private");
        println!("http://work.weixin.qq.com/private");
        println!("https://user:password@work.weixin.qq.com/private");
        println!("Open https://work.weixin.qq.com/private");
        println!("{{\"authorizationUrl\":\"https://work.weixin.qq.com/private\"}}");
    } else {
        println!("https://work.weixin.qq.com/fixture-qr");
    }
    io::stdout().flush().unwrap();
    fs::write(root.join("wecom-fixture-link-emitted"), "ready").unwrap();
    if matches!(mode.trim(), "hold" | "unsafe") {
        while !root.join("wecom-fixture-release").is_file() {
            thread::sleep(Duration::from_millis(10));
        }
    }
    fs::write(
        root.join("wecom-fixture-state"),
        if mode.trim() == "no-confirm" {
            "unauthorized"
        } else {
            "authorized"
        },
    )
    .unwrap();
}
