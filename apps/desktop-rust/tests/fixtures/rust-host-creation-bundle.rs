//! Inspect and privately stage generated Creation bytes through the normal native CLI.

use super::*;

const PACKAGE: &str = "@dsh-local/creation-cli-fixture";

fn creation_command(profile: &Path, args: &[&str]) -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"));
    command
        .arg("plugins")
        .args(args)
        .env("HYDRA_HOME", profile)
        .env("PATH", profile.join("empty-path"))
        .env_remove("HYDRA_RUST_DESKTOP_INSTANCE")
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command
}

fn cli(profile: &Path, args: &[&str]) -> Output {
    creation_command(profile, args).output().unwrap()
}

fn checked(profile: &Path, args: &[&str]) -> Value {
    checked_output(cli(profile, args))
}

fn checked_output(result: Output) -> Value {
    assert!(
        result.status.success(),
        "creation CLI failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.stderr.is_empty(), "{:?}", result.stderr);
    serde_json::from_slice(&result.stdout).unwrap()
}

fn inspect(profile: &Path, source: &Path) -> Value {
    checked(
        profile,
        &[
            "inspect-creation",
            source.to_str().unwrap(),
            "--reserved-package",
            PACKAGE,
        ],
    )
}

fn stage_args<'a>(source: &'a Path, digest: &'a str) -> [&'a str; 6] {
    [
        "stage-creation",
        source.to_str().unwrap(),
        "--reserved-package",
        PACKAGE,
        "--bundle-sha256",
        digest,
    ]
}

fn profile_args<'a>(operation: &'a str, name: &'a str, digest: &'a str) -> [&'a str; 5] {
    [
        operation,
        "--reserved-package",
        name,
        "--bundle-sha256",
        digest,
    ]
}

fn profile_state(digest: &str, installed: bool, changed: bool) -> Value {
    json!({"name":PACKAGE,"version":"2.0.0","bundleSha256":digest,
        "installed":installed,"changed":changed,"application":"not-applied"})
}

fn assert_profile_listing(profile: &Path, digest: &str, installed: bool) {
    let listing = checked(profile, &["list"]);
    assert_eq!(listing["entries"], json!([]));
    assert_eq!(
        listing["creationBundles"],
        json!([
            {"name":PACKAGE,"version":"2.0.0","bundleSha256":digest,
                "installed":installed,"application":"not-applied"}
        ])
    );
}

fn assert_captured(cache: &Path, files: &[(String, Vec<u8>)]) {
    for (name, bytes) in files {
        assert_eq!(fs::read(cache.join(name)).unwrap(), *bytes);
    }
}

fn relative_link(target: &str, path: &Path, directory: bool) -> bool {
    #[cfg(unix)]
    let result = {
        let _ = directory;
        std::os::unix::fs::symlink(target, path)
    };
    #[cfg(windows)]
    let result = if directory {
        std::os::windows::fs::symlink_dir(target, path)
    } else {
        std::os::windows::fs::symlink_file(target, path)
    };
    match result {
        Ok(()) => true,
        #[cfg(windows)]
        Err(error) if error.raw_os_error() == Some(1314) => {
            eprintln!("creation relative symlink CLI capability: unavailable; omitted_cases=1; omitted_links=2; reason=Windows privilege not held (1314)");
            false
        }
        Err(error) => panic!("native relative symlink creation failed: {error}"),
    }
}

fn assert_link_text(path: &Path, expected: &str) {
    assert!(fs::symlink_metadata(path).unwrap().file_type().is_symlink());
    let actual = fs::read_link(path).unwrap();
    #[cfg(windows)]
    assert_eq!(
        actual.to_str().unwrap().replace('\\', "/"),
        expected.replace('\\', "/")
    );
    #[cfg(not(windows))]
    assert_eq!(actual, Path::new(expected));
}

#[test]
fn creation_cli_reviews_captures_and_deduplicates_without_execution_or_activation() {
    let profile = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let marker = profile.path().join("must-never-execute.txt");
    fs::create_dir(source.path().join("dist")).unwrap();
    fs::create_dir(source.path().join("src")).unwrap();
    let sentinel = format!(
        "import {{ writeFileSync }} from 'node:fs';\nwriteFileSync({}, 'executed');\nexport default {{}};\n",
        json!(marker)
    );
    let package = json!({
        "name":PACKAGE,"version":"1.2.3","type":"module",
        "exports":{".":"./dist/runtime.js","./feature":"./dist/feature.mjs","./client":"./dist/client.js"},
        "dsh":{"bundle":{"patch":"./cordis.patch.yml"},"client":{}}
    });
    let patch = json!([{"insert":[
        {"id":format!("{PACKAGE}:main"),"name":PACKAGE,"config":{"label":"ordinary fixture data"}},
        {"id":format!("{PACKAGE}:feature"),"name":format!("{PACKAGE}/feature")}
    ]}]);
    let files = vec![
        ("package.json".into(), package.to_string().into_bytes()),
        ("cordis.patch.yml".into(), patch.to_string().into_bytes()),
        ("dist/runtime.js".into(), sentinel.as_bytes().to_vec()),
        ("dist/feature.mjs".into(), sentinel.as_bytes().to_vec()),
        ("dist/client.js".into(), sentinel.as_bytes().to_vec()),
        ("ordinary-asset.txt".into(), sentinel.into_bytes()),
        (
            "src/runtime.ts".into(),
            b"export const originalSource: string = 'requires a separate build';\n".to_vec(),
        ),
    ];
    for (name, bytes) in &files {
        fs::write(source.path().join(name), bytes).unwrap();
    }
    let reviewed = inspect(profile.path(), source.path());
    assert_eq!(reviewed["name"], PACKAGE);
    assert_eq!(reviewed["version"], "1.2.3");
    let digest = reviewed["bundleSha256"].as_str().unwrap();
    assert!(digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let expected_entries = json!([
        {"kind":"runtime","rowId":format!("{PACKAGE}:main"),"specifier":PACKAGE,"target":"./dist/runtime.js"},
        {"kind":"runtime","rowId":format!("{PACKAGE}:feature"),"specifier":format!("{PACKAGE}/feature"),"target":"./dist/feature.mjs"},
        {"kind":"client","specifier":format!("{PACKAGE}/client"),"target":"./dist/client.js"}
    ]);
    assert_eq!(reviewed["entries"], expected_entries);
    let default_home = tempfile::tempdir().unwrap();
    let no_home = creation_command(
        default_home.path(),
        &[
            "inspect-creation",
            source.path().to_str().unwrap(),
            "--reserved-package",
            PACKAGE,
        ],
    )
    .env_remove("HYDRA_HOME")
    .env("USERPROFILE", default_home.path())
    .env("HOME", default_home.path())
    .output()
    .unwrap();
    assert_eq!(checked_output(no_home), reviewed);
    assert_eq!(fs::read_dir(default_home.path()).unwrap().count(), 0);

    let concurrent_profile = tempfile::tempdir().unwrap();
    // A Creator action starts after the Host has initialized its profile format.
    checked(concurrent_profile.path(), &["prune"]);
    let barrier = std::sync::Barrier::new(3);
    let competing = std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            barrier.wait();
            checked(
                concurrent_profile.path(),
                &stage_args(source.path(), digest),
            )
        });
        let second = scope.spawn(|| {
            barrier.wait();
            checked(
                concurrent_profile.path(),
                &stage_args(source.path(), digest),
            )
        });
        barrier.wait();
        [first.join().unwrap(), second.join().unwrap()]
    });
    let mut reused: Vec<_> = competing
        .iter()
        .map(|result| result["reused"].as_bool().unwrap())
        .collect();
    reused.sort_unstable();
    assert_eq!(reused, [false, true]);
    let concurrent_cache_path = format!("plugins/data/creation-candidates/{digest}");
    for result in &competing {
        assert_eq!(result["artifact"], reviewed);
        assert_eq!(result["cachePath"], concurrent_cache_path);
    }
    let concurrent_cache = concurrent_profile.path().join(&concurrent_cache_path);
    assert_captured(&concurrent_cache, &files);
    assert_eq!(
        fs::read_dir(concurrent_cache.parent().unwrap())
            .unwrap()
            .count(),
        1
    );
    assert_eq!(
        checked(concurrent_profile.path(), &["list"])["entries"],
        json!([])
    );
    assert!(!marker.exists());
    assert!(!profile
        .path()
        .join("plugins/data/creation-candidates")
        .exists());
    let staged = checked(profile.path(), &stage_args(source.path(), digest));
    assert_eq!(staged["artifact"], reviewed);
    assert_eq!(staged["reused"], false);
    let cache_path = format!("plugins/data/creation-candidates/{digest}");
    assert_eq!(staged["cachePath"], cache_path);
    let cache = profile.path().join(&cache_path);
    assert_captured(&cache, &files);
    let repeated = checked(profile.path(), &stage_args(source.path(), digest));
    assert_eq!(
        repeated,
        json!({"artifact":reviewed,"reused":true,"cachePath":cache_path})
    );

    fs::write(
        source.path().join("dist/runtime.js"),
        "export default 'changed built bytes';\n",
    )
    .unwrap();
    let changed = inspect(profile.path(), source.path());
    assert_ne!(changed["bundleSha256"], reviewed["bundleSha256"]);
    assert!(!cli(profile.path(), &stage_args(source.path(), digest))
        .status
        .success());
    assert_captured(&cache, &files);
    fs::write(source.path().join("dist/runtime.js"), &files[2].1).unwrap();
    assert_eq!(inspect(profile.path(), source.path()), reviewed);

    fs::remove_file(source.path().join("dist/feature.mjs")).unwrap();
    assert!(!cli(
        profile.path(),
        &[
            "inspect-creation",
            source.path().to_str().unwrap(),
            "--reserved-package",
            PACKAGE
        ]
    )
    .status
    .success());
    assert!(!cli(profile.path(), &stage_args(source.path(), digest))
        .status
        .success());
    assert_captured(&cache, &files);
    fs::write(source.path().join("dist/feature.mjs"), &files[3].1).unwrap();
    fs::write(
        source.path().join("cordis.patch.yml"),
        json!([{"insert":[{"id":format!("{PACKAGE}:foreign"),"name":"@foreign/package"}]}])
            .to_string(),
    )
    .unwrap();
    assert!(!cli(
        profile.path(),
        &[
            "inspect-creation",
            source.path().to_str().unwrap(),
            "--reserved-package",
            PACKAGE
        ]
    )
    .status
    .success());
    assert!(!cli(profile.path(), &stage_args(source.path(), digest))
        .status
        .success());
    assert_captured(&cache, &files);
    fs::write(source.path().join("cordis.patch.yml"), &files[1].1).unwrap();
    assert_eq!(
        checked(profile.path(), &stage_args(source.path(), digest))["reused"],
        true
    );
    assert_eq!(fs::read_dir(cache.parent().unwrap()).unwrap().count(), 1);
    assert!(!profile.path().join("native-plugin-bundles.json").exists());
    assert_eq!(checked(profile.path(), &["list"])["entries"], json!([]));
    assert!(!marker.exists());

    let actual = json!({"name":PACKAGE,"version":"1.2.3","entries":expected_entries,
        "reviewDigestCharacters":64,"stagedBuiltBytesMatch":true,"deduplicated":true,
        "staleReviewRejected":true,"acceptedOriginalUnchanged":true,"missingBuiltEntryRejected":true,
        "foreignPatchRejected":true,"stagedCandidates":1,"activePlugins":0,"javascriptExecuted":false});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-creation-bundle.json")).unwrap();
    assert_eq!(actual, expected, "creation capture transcript mismatch");

    let tampered = b"export default 'retained cache was modified';\n";
    fs::write(cache.join("dist/runtime.js"), tampered).unwrap();
    assert!(!cli(profile.path(), &stage_args(source.path(), digest))
        .status
        .success());
    assert_eq!(fs::read(cache.join("dist/runtime.js")).unwrap(), tampered);
    for (name, bytes) in &files {
        if name != "dist/runtime.js" {
            assert_eq!(fs::read(cache.join(name)).unwrap(), *bytes);
        }
    }
    assert_eq!(fs::read_dir(cache.parent().unwrap()).unwrap().count(), 1);
    assert_eq!(inspect(profile.path(), source.path()), reviewed);
    assert_eq!(checked(profile.path(), &["list"])["entries"], json!([]));
    assert!(!marker.exists());
}

#[test]
fn creation_cli_preserves_and_reopens_nested_relative_file_and_directory_links() {
    let profile = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    fs::create_dir_all(source.path().join("dist/nested")).unwrap();
    let built = b"export default function retainedRelativeEntry() {}\n";
    fs::write(source.path().join("dist/built.js"), built).unwrap();
    #[cfg(unix)]
    let (file_target, directory_target) = ("../built.js", "../dist/nested");
    #[cfg(windows)]
    let (file_target, directory_target) = (r"..\built.js", r"..\dist\nested");
    if !relative_link(
        file_target,
        &source.path().join("dist/nested/runtime.js"),
        false,
    ) || !relative_link(directory_target, &source.path().join("dist/alias"), true)
    {
        return;
    }
    fs::write(
        source.path().join("package.json"),
        json!({
            "name":PACKAGE,"version":"1.2.4","type":"module",
            "exports":{".":"./dist/nested/runtime.js","./feature":"./dist/alias/runtime.js"},
            "dsh":{"bundle":{"patch":"./cordis.patch.yml"}}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        source.path().join("cordis.patch.yml"),
        json!([{"insert":[
            {"id":format!("{PACKAGE}:nested"),"name":PACKAGE},
            {"id":format!("{PACKAGE}:alias"),"name":format!("{PACKAGE}/feature")}
        ]}])
        .to_string(),
    )
    .unwrap();
    let reviewed = inspect(profile.path(), source.path());
    assert_eq!(
        reviewed["entries"],
        json!([
            {"kind":"runtime","rowId":format!("{PACKAGE}:nested"),"specifier":PACKAGE,"target":"./dist/nested/runtime.js"},
            {"kind":"runtime","rowId":format!("{PACKAGE}:alias"),"specifier":format!("{PACKAGE}/feature"),"target":"./dist/alias/runtime.js"}
        ])
    );
    let digest = reviewed["bundleSha256"].as_str().unwrap();
    let staged = checked(profile.path(), &stage_args(source.path(), digest));
    assert_eq!(staged["artifact"], reviewed);
    assert_eq!(staged["reused"], false);
    let expected_cache = format!("plugins/data/creation-candidates/{digest}");
    assert_eq!(staged["cachePath"], expected_cache);
    let cache = profile.path().join(&expected_cache);
    for root in [source.path(), cache.as_path()] {
        assert_link_text(&root.join("dist/nested/runtime.js"), file_target);
        assert_link_text(&root.join("dist/alias"), directory_target);
        assert_eq!(
            fs::read(root.join("dist/nested/runtime.js")).unwrap(),
            built
        );
        assert_eq!(fs::read(root.join("dist/alias/runtime.js")).unwrap(), built);
        assert!(fs::metadata(root.join("dist/alias")).unwrap().is_dir());
    }
    assert_eq!(inspect(profile.path(), &cache), reviewed);
    let reopened = checked(profile.path(), &stage_args(source.path(), digest));
    assert_eq!(
        reopened,
        json!({"artifact":reviewed,"reused":true,"cachePath":expected_cache})
    );
    assert_link_text(&cache.join("dist/nested/runtime.js"), file_target);
    assert_link_text(&cache.join("dist/alias"), directory_target);
    assert_eq!(fs::read_dir(cache.parent().unwrap()).unwrap().count(), 1);
    assert_eq!(checked(profile.path(), &["list"])["entries"], json!([]));
    eprintln!("creation relative symlink CLI capability: available; exercised_cases=1; retained_links=2; omitted_cases=0");
}

#[test]
fn creation_profile_install_undo_and_restore_persist_without_applying_or_requiring_the_workspace() {
    let profile = tempfile::tempdir().unwrap();
    let other_profile = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let source = workspace.path().join("generated");
    fs::create_dir_all(source.join("dist")).unwrap();
    let marker = profile.path().join("creator-must-never-execute.txt");
    let built = format!(
        "import {{writeFileSync}} from 'node:fs';\nwriteFileSync({}, 'executed');\nexport default {{}};\n",
        json!(marker)
    );
    fs::write(source.join("dist/runtime.js"), &built).unwrap();
    fs::write(
        source.join("package.json"),
        json!({
            "name":PACKAGE,"version":"2.0.0","type":"module","exports":"./dist/runtime.js",
            "dsh":{"bundle":{"patch":"./cordis.patch.yml"}}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        source.join("cordis.patch.yml"),
        json!([{"insert":[
            {"id":format!("{PACKAGE}:durable"),"name":PACKAGE}
        ]}])
        .to_string(),
    )
    .unwrap();
    let reviewed = inspect(profile.path(), &source);
    let digest = reviewed["bundleSha256"].as_str().unwrap();
    let staged = checked(profile.path(), &stage_args(&source, digest));
    assert_eq!(staged["artifact"], reviewed);
    fs::write(
        source.join("dist/runtime.js"),
        "export default 'another revision of the reserved name';",
    )
    .unwrap();
    let competing = inspect(profile.path(), &source);
    let competing_digest = competing["bundleSha256"].as_str().unwrap();
    assert_ne!(digest, competing_digest);
    assert_eq!(
        checked(profile.path(), &stage_args(&source, competing_digest))["artifact"],
        competing
    );
    let cache = profile
        .path()
        .join(format!("plugins/data/creation-candidates/{digest}"));
    let moved_source = workspace.path().join("offline-source");
    let owned_root = fs::canonicalize(workspace.path()).unwrap();
    assert!(fs::canonicalize(&source).unwrap().starts_with(&owned_root));
    assert!(fs::canonicalize(moved_source.parent().unwrap())
        .unwrap()
        .starts_with(&owned_root));
    fs::rename(&source, &moved_source).unwrap();
    assert!(!source.exists());
    assert_eq!(
        fs::read(cache.join("dist/runtime.js")).unwrap(),
        built.as_bytes()
    );

    let installed = checked(
        profile.path(),
        &profile_args("install-creation", PACKAGE, digest),
    );
    assert_eq!(installed, profile_state(digest, true, true));
    assert_profile_listing(profile.path(), digest, true);
    let document = profile.path().join("native-plugin-bundles.json");
    let selected = fs::read(&document).unwrap();
    let competing_install = cli(
        profile.path(),
        &profile_args("install-creation", PACKAGE, competing_digest),
    );
    assert!(!competing_install.status.success());
    assert!(String::from_utf8_lossy(&competing_install.stderr)
        .contains("belongs to another reviewed revision"));
    assert_eq!(fs::read(&document).unwrap(), selected);
    assert_eq!(
        checked(
            profile.path(),
            &profile_args("install-creation", PACKAGE, digest)
        ),
        profile_state(digest, true, false)
    );
    assert_eq!(fs::read(&document).unwrap(), selected);
    let stale = "0".repeat(64);
    for operation in ["install-creation", "undo-creation", "restore-creation"] {
        for (name, sha) in [
            (PACKAGE, stale.as_str()),
            ("@dsh-local/other-creation", digest),
        ] {
            assert!(!cli(profile.path(), &profile_args(operation, name, sha))
                .status
                .success());
            assert_eq!(fs::read(&document).unwrap(), selected);
        }
    }
    assert!(!cli(
        other_profile.path(),
        &profile_args("install-creation", PACKAGE, digest)
    )
    .status
    .success());
    let isolated = checked(other_profile.path(), &["list"]);
    assert_eq!(isolated["entries"], json!([]));
    assert_eq!(isolated["creationBundles"], json!([]));
    assert!(!other_profile
        .path()
        .join("native-plugin-bundles.json")
        .exists());
    assert!(!other_profile
        .path()
        .join("plugins/data/creation-candidates")
        .exists());

    assert_eq!(
        checked(
            profile.path(),
            &profile_args("undo-creation", PACKAGE, digest)
        ),
        profile_state(digest, false, true)
    );
    assert_profile_listing(profile.path(), digest, false);
    let removed = fs::read(&document).unwrap();
    assert!(!cli(
        profile.path(),
        &profile_args("restore-creation", PACKAGE, competing_digest),
    )
    .status
    .success());
    assert_eq!(fs::read(&document).unwrap(), removed);
    assert_eq!(
        checked(
            profile.path(),
            &profile_args("undo-creation", PACKAGE, digest)
        ),
        profile_state(digest, false, false)
    );
    assert_eq!(fs::read(&document).unwrap(), removed);
    assert!(!cli(
        profile.path(),
        &profile_args("install-creation", PACKAGE, digest)
    )
    .status
    .success());
    assert_eq!(fs::read(&document).unwrap(), removed);
    assert_eq!(
        checked(
            profile.path(),
            &profile_args("restore-creation", PACKAGE, digest)
        ),
        profile_state(digest, true, true)
    );
    assert_profile_listing(profile.path(), digest, true);
    assert_eq!(
        fs::read(cache.join("dist/runtime.js")).unwrap(),
        built.as_bytes()
    );

    assert_eq!(
        checked(
            profile.path(),
            &profile_args("undo-creation", PACKAGE, digest)
        ),
        profile_state(digest, false, true)
    );
    let before_tamper = fs::read(&document).unwrap();
    let tampered = b"export default 'modified retained tree';\n";
    fs::write(cache.join("dist/runtime.js"), tampered).unwrap();
    assert!(!cli(
        profile.path(),
        &profile_args("restore-creation", PACKAGE, digest)
    )
    .status
    .success());
    assert_eq!(fs::read(&document).unwrap(), before_tamper);
    assert_eq!(fs::read(cache.join("dist/runtime.js")).unwrap(), tampered);
    assert_profile_listing(profile.path(), digest, false);
    assert!(!marker.exists());

    let actual = json!({"workspaceRequiredAfterStaging":false,
        "profileOperations":[
            {"operation":"install","installed":true,"changed":true},
            {"operation":"install","installed":true,"changed":false},
            {"operation":"undo","installed":false,"changed":true},
            {"operation":"undo","installed":false,"changed":false},
            {"operation":"restore","installed":true,"changed":true},
            {"operation":"undo","installed":false,"changed":true}],
        "application":"not-applied","selectedCreationRecords":1,"nativeEntries":0,
        "staleShaAndMismatchedPackageRejected":true,"refusedChangesPreserveDocument":true,
        "competingRetainedRevisionRejected":true,
        "installAfterUndoRejected":true,"tamperedRetainedTreeRejected":true,
        "otherProfileCreationRecords":0,"javascriptExecuted":false});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-creation-profile.json")).unwrap();
    assert_eq!(
        actual, expected,
        "durable Creator profile transcript mismatch"
    );
}
