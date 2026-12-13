//! Select the command and resolve the assets that belong to this installation.

use super::{remote_access_http, remote_pairings::Config as PairingConfig, web_tls};
use clap::{builder::PathBufValueParser, value_parser, Arg, ArgAction, ArgMatches, Command};
use hyper::http::uri::Authority;
use std::{
    env,
    ffi::{OsStr, OsString},
    io::{self, IsTerminal, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::{self, ExitCode},
    time::Duration,
};

pub(super) enum Invocation {
    DesktopChild(PathBuf),
    Web(Web),
    Desktop(PathBuf),
    Headless(Vec<OsString>),
    Acp,
    JsonRpc,
    Migrate(Vec<OsString>),
    Plugins(Vec<OsString>),
    Exit(ExitCode),
}

pub(super) struct Web {
    pub frontend: PathBuf,
    pub bind: SocketAddr,
    pub trusted: Vec<Authority>,
    pub open_browser: bool,
    pub authenticate: bool,
    pub tls: Option<web_tls::Credentials>,
    pub public_host: Option<Authority>,
    pub invite_lifetime_ms: u64,
    pub pairing: PairingConfig,
    pub session_sharing: Option<remote_access_http::Config>,
}

pub(super) fn parse(mut args: Vec<OsString>) -> io::Result<Invocation> {
    if args.is_empty() {
        return interactive();
    }
    if args[0] == "--profile"
        || args[0]
            .to_str()
            .is_some_and(|arg| arg.starts_with("--profile="))
    {
        let profile = take_profile(&mut args)?;
        match profile.as_os_str().to_str() {
            Some("web" | "headless") => args.insert(0, profile),
            _ => {
                return Err(io::Error::other(
                    "the Rust preview supports the web and headless profiles",
                ))
            }
        }
    }

    let first = args[0].as_os_str();
    if first == "headless" || first == "migrate" || first == "plugins" {
        let tail = args.split_off(1);
        return Ok(match args[0].to_str() {
            Some("headless") => Invocation::Headless(tail),
            Some("plugins") => Invocation::Plugins(tail),
            _ => Invocation::Migrate(tail),
        });
    }
    if args.len() == 1
        && !first.to_string_lossy().starts_with('-')
        && !matches!(
            first.to_str(),
            Some("help" | "web" | "desktop" | "acp" | "jsonrpc")
        )
        && env::var_os("HYDRA_RUST_DESKTOP_INSTANCE").is_some()
    {
        return Ok(Invocation::DesktopChild(PathBuf::from(args.remove(0))));
    }

    let matches = match command().try_get_matches_from(args) {
        Ok(matches) => matches,
        Err(error) => return parse_exit(error),
    };
    match matches.subcommand() {
        Some(("web", options)) => web(options),
        Some(("desktop", options)) => Ok(Invocation::Desktop(dist(options)?)),
        Some(("acp", _)) => Ok(Invocation::Acp),
        Some(("jsonrpc", _)) => Ok(Invocation::JsonRpc),
        _ => Err(io::Error::other("specify a Hydra command")),
    }
}

fn command() -> Command {
    Command::new("hydra")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Run Hydra with the native Rust Host")
        .no_binary_name(true)
        .subcommand_required(true)
        .after_help("Select Web or Headless with --profile <name>.")
        .subcommand(
            Command::new("web")
                .about("Serve the Hydra Web UI")
                .arg(frontend_arg())
                .arg(
                    Arg::new("host")
                        .long("host")
                        .default_value("127.0.0.1")
                        .value_name("HOST"),
                )
                .arg(
                    Arg::new("port")
                        .long("port")
                        .default_value("3080")
                        .value_parser(value_parser!(u16))
                        .value_name("PORT"),
                )
                .arg(
                    Arg::new("trusted-host")
                        .long("trusted-host")
                        .action(ArgAction::Append)
                        .num_args(1..)
                        .value_name("AUTHORITY"),
                )
                .arg(
                    Arg::new("no-open")
                        .long("no-open")
                        .action(ArgAction::SetTrue)
                        .help("Keep the browser closed"),
                )
                .arg(
                    Arg::new("authenticate")
                        .long("authenticate")
                        .action(ArgAction::SetTrue)
                        .help("Require a launch token and signed owner cookies"),
                )
                .arg(
                    Arg::new("tls-cert")
                        .long("tls-cert")
                        .value_name("FILE")
                        .requires("tls-key")
                        .value_parser(PathBufValueParser::new())
                        .help("Serve HTTPS using this PEM certificate chain"),
                )
                .arg(
                    Arg::new("tls-key")
                        .long("tls-key")
                        .value_name("FILE")
                        .requires("tls-cert")
                        .value_parser(PathBufValueParser::new())
                        .help("Read an unencrypted PEM private key"),
                )
                .arg(
                    Arg::new("public-host")
                        .long("public-host")
                        .value_name("HOST")
                        .requires("tls-cert")
                        .help("Advertise this TLS hostname on the bound port"),
                )
                .arg(
                    Arg::new("invite-lifetime-ms")
                        .long("invite-lifetime-ms")
                        .value_name("MILLISECONDS")
                        .requires("tls-cert")
                        .value_parser(value_parser!(u64).range(100..=2_147_483_647))
                        .help("Set the lifetime of a remote browser invitation"),
                )
                .arg(
                    Arg::new("allow-session-sharing")
                        .long("allow-session-sharing")
                        .action(ArgAction::SetTrue)
                        .requires("tls-cert")
                        .help("Allow owners to share a Session transcript over HTTPS"),
                )
                .arg(
                    Arg::new("session-share-lifetime-seconds")
                        .long("session-share-lifetime-seconds")
                        .value_name("SECONDS")
                        .requires("allow-session-sharing")
                        .value_parser(value_parser!(u64).range(1..=86_400))
                        .help("Set the lifetime of a Session sharing grant"),
                )
                .arg(
                    Arg::new("session-share-max-grants")
                        .long("session-share-max-grants")
                        .value_name("COUNT")
                        .requires("allow-session-sharing")
                        .value_parser(value_parser!(u16).range(1..=1024))
                        .help("Set the maximum number of live Session sharing grants"),
                )
                .arg(
                    Arg::new("pairing-lifetime-ms")
                        .long("pairing-lifetime-ms")
                        .value_name("MILLISECONDS")
                        .requires("tls-cert")
                        .value_parser(value_parser!(u64).range(1..=2_147_483_647))
                        .help("Set the lifetime of a device pairing request"),
                )
                .arg(
                    Arg::new("pairing-creation-interval-ms")
                        .long("pairing-creation-interval-ms")
                        .value_name("MILLISECONDS")
                        .requires("tls-cert")
                        .value_parser(value_parser!(u64).range(1..=2_147_483_647))
                        .help("Set the minimum interval between device pairing requests"),
                )
                .arg(
                    Arg::new("pairing-poll-interval-ms")
                        .long("pairing-poll-interval-ms")
                        .value_name("MILLISECONDS")
                        .requires("tls-cert")
                        .value_parser(value_parser!(u64).range(1..=2_147_483_647))
                        .help("Set the minimum interval between pairing status checks"),
                )
                .arg(
                    Arg::new("pairing-max-requests")
                        .long("pairing-max-requests")
                        .value_name("COUNT")
                        .requires("tls-cert")
                        .value_parser(value_parser!(u16).range(1..=1024))
                        .help("Set the maximum number of retained device pairing requests"),
                ),
        )
        .subcommand(
            Command::new("desktop")
                .about("Open the native Desktop window")
                .arg(frontend_arg()),
        )
        .subcommand(Command::new("headless").about("Run one task and print the final answer"))
        .subcommand(Command::new("acp").about("Serve Agent Client Protocol over stdio"))
        .subcommand(Command::new("jsonrpc").about("Serve the Hydra SDK protocol over stdio"))
        .subcommand(Command::new("migrate").about("Inventory a legacy Cordis profile"))
        .subcommand(Command::new("plugins").about("Manage native Host plugin settings"))
}

fn frontend_arg() -> Arg {
    Arg::new("frontend-dist")
        .long("frontend-dist")
        .value_name("DIRECTORY")
        .value_parser(PathBufValueParser::new())
        .help("Staged Web frontend directory")
}

fn parse_exit(error: clap::Error) -> io::Result<Invocation> {
    let code = if error.use_stderr() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    };
    error.print()?;
    Ok(Invocation::Exit(code))
}

fn take_profile(args: &mut Vec<OsString>) -> io::Result<OsString> {
    let flag = args.remove(0);
    if flag == "--profile" && !args.is_empty() {
        return Ok(args.remove(0));
    }
    flag.to_str()
        .and_then(|flag| flag.strip_prefix("--profile="))
        .filter(|name| !name.is_empty())
        .map(OsString::from)
        .ok_or_else(|| io::Error::other("--profile needs a name"))
}

fn web(options: &ArgMatches) -> io::Result<Invocation> {
    let host = options.get_one::<String>("host").expect("host default");
    let (address, local_name) = if host.eq_ignore_ascii_case("localhost") {
        (
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            Some(Authority::from_static("localhost")),
        )
    } else {
        let address = host
            .parse::<IpAddr>()
            .map_err(|_| io::Error::other("--host expects a specific IP address or localhost"))?;
        (address, None)
    };
    if address.to_canonical().is_unspecified() {
        return Err(io::Error::other("--host requires a specific address"));
    }
    let tls = options
        .get_one::<PathBuf>("tls-cert")
        .zip(options.get_one::<PathBuf>("tls-key"))
        .map(|(cert, key)| web_tls::Credentials {
            cert: cert.clone(),
            key: key.clone(),
        });
    let authenticate = options.get_flag("authenticate") || tls.is_some();
    if authenticate && tls.is_none() && !address.to_canonical().is_loopback() {
        return Err(io::Error::other(
            "--authenticate requires a loopback HTTP listener",
        ));
    }
    let public_host = options
        .get_one::<String>("public-host")
        .map(|host| {
            let authority = parse_authority(host)?;
            if authority.port().is_some() {
                return Err(io::Error::other(
                    "--public-host takes a hostname without a port",
                ));
            }
            Ok(authority)
        })
        .transpose()?;
    let mut trusted = options
        .get_many::<String>("trusted-host")
        .into_iter()
        .flatten()
        .map(|authority| parse_authority(authority))
        .collect::<io::Result<Vec<_>>>()?;
    trusted.extend(local_name);
    let open_browser = !options.get_flag("no-open")
        && !["SSH_CONNECTION", "SSH_TTY"].into_iter().any(|name| {
            env::var_os(name).is_some_and(|value| !value.to_string_lossy().trim().is_empty())
        });
    let defaults = PairingConfig::default();
    let pairing = PairingConfig {
        lifetime: options
            .get_one::<u64>("pairing-lifetime-ms")
            .map(|value| Duration::from_millis(*value))
            .unwrap_or(defaults.lifetime),
        max_entries: options
            .get_one::<u16>("pairing-max-requests")
            .map(|value| usize::from(*value))
            .unwrap_or(defaults.max_entries),
        create_interval: options
            .get_one::<u64>("pairing-creation-interval-ms")
            .map(|value| Duration::from_millis(*value))
            .unwrap_or(defaults.create_interval),
        poll_interval: options
            .get_one::<u64>("pairing-poll-interval-ms")
            .map(|value| Duration::from_millis(*value))
            .unwrap_or(defaults.poll_interval),
    };
    if pairing.lifetime <= pairing.poll_interval {
        return Err(io::Error::other(
            "--pairing-lifetime-ms must exceed --pairing-poll-interval-ms",
        ));
    }
    let session_sharing = options.get_flag("allow-session-sharing").then(|| {
        let defaults = remote_access_http::Config::default();
        remote_access_http::Config {
            lifetime: options
                .get_one::<u64>("session-share-lifetime-seconds")
                .map(|value| Duration::from_secs(*value))
                .unwrap_or(defaults.lifetime),
            capacity: options
                .get_one::<u16>("session-share-max-grants")
                .map(|value| usize::from(*value))
                .unwrap_or(defaults.capacity),
        }
    });
    Ok(Invocation::Web(Web {
        frontend: dist(options)?,
        bind: SocketAddr::new(
            address,
            *options.get_one::<u16>("port").expect("port default"),
        ),
        trusted,
        open_browser,
        authenticate,
        tls,
        public_host,
        invite_lifetime_ms: options
            .get_one::<u64>("invite-lifetime-ms")
            .copied()
            .unwrap_or(super::remote_invite::DEFAULT_LIFETIME_MS),
        pairing,
        session_sharing,
    }))
}

pub(super) fn parse_authority(input: &str) -> io::Result<Authority> {
    let authority: Authority = input
        .parse()
        .map_err(|_| io::Error::other("invalid HTTP authority"))?;
    if authority.host().is_empty()
        || input.contains('@')
        || authority.port().is_some_and(|port| port.as_u16() == 0)
        || (authority.port().is_none() && input != authority.host())
    {
        return Err(io::Error::other("invalid HTTP authority"));
    }
    Ok(authority)
}

fn dist(options: &ArgMatches) -> io::Result<PathBuf> {
    let path = match options
        .get_one::<PathBuf>("frontend-dist")
        .cloned()
        .or_else(|| env::var_os("HYDRA_FRONTEND_DIST").map(PathBuf::from))
    {
        Some(path) => path,
        None => match hydra_desktop_rust::native_installation::load(&env::current_exe()?)? {
            Some(installation) => installation.frontend,
            None => sibling("web-dist")?,
        },
    };
    if !path.join("index.html").is_file() {
        return Err(io::Error::other(
            "staged frontend missing index.html; set --frontend-dist or HYDRA_FRONTEND_DIST",
        ));
    }
    path.canonicalize()
}

fn sibling(name: impl AsRef<Path>) -> io::Result<PathBuf> {
    let exe = env::current_exe()?;
    let directory = exe
        .parent()
        .ok_or_else(|| io::Error::other("installation directory unavailable"))?;
    Ok(directory.join(name))
}

pub(super) fn desktop(frontend: PathBuf) -> io::Result<ExitCode> {
    let desktop = match env::var_os("HYDRA_DESKTOP_RUST_BIN") {
        Some(path) => PathBuf::from(path),
        None => match hydra_desktop_rust::native_installation::load(&env::current_exe()?)? {
            Some(installation) => installation.desktop,
            None => sibling(format!("hydra-desktop-rust{}", env::consts::EXE_SUFFIX))?,
        },
    };
    let mut command = process::Command::new(desktop.canonicalize()?);
    command
        .arg("--rust-host")
        .arg(env::current_exe()?)
        .arg(frontend);
    if let Some(home) = profile()? {
        command.env("HYDRA_HOME", home);
    }
    let status = command.status()?;
    Ok(status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from))
}

/// Installed entry points share one dedicated native data root; source previews keep explicit homes.
pub(super) fn profile() -> io::Result<Option<PathBuf>> {
    let checked = |profile: PathBuf| -> io::Result<PathBuf> {
        match std::fs::symlink_metadata(&profile) {
            Ok(_) => super::profile_format::check_home(&profile, true)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                super::profile_format::prepare_home(&profile, false)?;
            }
            Err(error) => return Err(error),
        }
        Ok(profile)
    };
    let configured = env::var_os("HYDRA_HOME");
    if hydra_desktop_rust::native_installation::load(&env::current_exe()?)?.is_some() {
        let profile = hydra_desktop_rust::native_installation::profile_home(
            configured.as_deref(),
            env::home_dir(),
        )?;
        Ok(Some(checked(profile)?.canonicalize()?))
    } else {
        // Preview servers may read an unowned profile without admitting a Chat writer.
        // Chat and plugin mutations acquire their own format guard before writing.
        Ok(configured
            .map(PathBuf::from)
            .filter(|path| path.is_absolute()))
    }
}

fn interactive() -> io::Result<Invocation> {
    if !io::stdin().is_terminal()
        || !io::stdout().is_terminal()
        || env::var_os("CI").is_some_and(|value| !value.is_empty())
    {
        return Err(io::Error::other(
            "use hydra web, hydra desktop, or hydra --profile headless <task>",
        ));
    }
    print!("1. Web\n2. Headless\n3. Desktop\nSelect a mode: ");
    let mut input = String::new();
    io::stdout().flush()?;
    io::stdin().read_line(&mut input)?;
    match input.trim() {
        "1" => parse(vec![OsStr::new("web").into()]),
        "2" => {
            print!("Task: ");
            input.clear();
            io::stdout().flush()?;
            io::stdin().read_line(&mut input)?;
            Ok(Invocation::Headless(vec![input
                .trim_end_matches(['\r', '\n'])
                .into()]))
        }
        "3" => parse(vec![OsStr::new("desktop").into()]),
        _ => Err(io::Error::other("select Web, Headless, or Desktop")),
    }
}
