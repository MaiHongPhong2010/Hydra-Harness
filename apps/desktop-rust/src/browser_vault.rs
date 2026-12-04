//! Profile-local Password manager and Contact info protected for the signed-in Windows user.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    ptr,
};
use tauri::Url;
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN},
    Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT},
};

const NAME: &str = "autofill-vault.dpapi";
const MAX_FILE: u64 = 4 * 1024 * 1024;
const MAX_PLAIN: usize = 2 * 1024 * 1024;
const HEADER: &[u8] = b"HYDRA-AUTOFILL-1\0";

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Request {
    Status,
    ListLogins,
    SaveLogin { login: LoginInput },
    RemoveLogin { id: String },
    ListContacts,
    GetContact { id: String },
    SaveContact { contact: ContactInput },
    RemoveContact { id: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct LoginInput {
    id: Option<String>,
    origin: String,
    username: String,
    password: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ContactInput {
    id: Option<String>,
    label: String,
    fields: BTreeMap<String, String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Data {
    logins: Vec<Login>,
    contacts: Vec<Contact>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Login {
    id: String,
    origin: String,
    username: String,
    password: String,
    created_at: String,
    updated_at: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Contact {
    id: String,
    label: String,
    fields: BTreeMap<String, String>,
    created_at: String,
    updated_at: String,
}

fn invalid() -> io::Error {
    io::Error::other("The saved Browser vault is invalid")
}

fn text(value: &str, maximum: usize, empty: bool) -> io::Result<()> {
    if (!empty && value.is_empty()) || value.len() > maximum || value.contains('\0') {
        return Err(io::Error::other("The Browser vault field is empty or exceeds its limit"));
    }
    Ok(())
}

fn id(value: &str) -> io::Result<()> {
    let parsed = uuid::Uuid::parse_str(value).map_err(|_| invalid())?;
    if parsed.get_version_num() != 4 || parsed.to_string() != value {
        return Err(invalid());
    }
    Ok(())
}

fn origin(value: &str) -> io::Result<String> {
    text(value, 2_048, false)?;
    let url = Url::parse(value).map_err(|_| io::Error::other("Enter an absolute HTTP or HTTPS website address"))?;
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
        return Err(io::Error::other("Enter an HTTP or HTTPS website address without credentials"));
    }
    Ok(url.origin().ascii_serialization())
}

fn fields(fields: &BTreeMap<String, String>) -> io::Result<()> {
    if fields.is_empty() {
        return Err(io::Error::other("Enter at least one contact field"));
    }
    for (key, value) in fields {
        let maximum = match key.as_str() {
            "name" | "organization" | "email" => 320,
            "givenName" | "additionalName" | "familyName" => 160,
            "tel" => 80,
            "addressLine1" | "addressLine2" => 500,
            "city" | "region" => 200,
            "postalCode" => 40,
            "countryCode" => 2,
            _ => return Err(io::Error::other("This contact field is unavailable")),
        };
        text(value, maximum, false)?;
        if key == "countryCode" && (value.len() != 2 || !value.bytes().all(|byte| byte.is_ascii_uppercase())) {
            return Err(io::Error::other("Use a two-letter country code"));
        }
    }
    Ok(())
}

fn timestamp() -> String {
    super::agent::timestamp()
}

fn protect(input: &[u8], decrypt: bool) -> io::Result<Vec<u8>> {
    let size = u32::try_from(input.len()).map_err(|_| invalid())?;
    let blob = CRYPT_INTEGER_BLOB { cbData: size, pbData: input.as_ptr().cast_mut() };
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: ptr::null_mut() };
    // DPAPI allocates output for the current user. The UI is forbidden for both operations.
    let success = unsafe {
        if decrypt {
            CryptUnprotectData(&blob, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        } else {
            CryptProtectData(&blob, ptr::null(), ptr::null(), ptr::null(), ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        }
    };
    if success == 0 {
        return Err(io::Error::other("Windows could not unlock the Browser vault for this user"));
    }
    let bytes = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        ptr::write_bytes(output.pbData, 0, output.cbData as usize);
        LocalFree(output.pbData.cast());
    }
    Ok(bytes)
}

fn open_file(path: &Path, write: bool) -> io::Result<File> {
    let file = OpenOptions::new().read(true).write(write).create(write).truncate(false)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(invalid());
    }
    Ok(file)
}

fn validate(data: &Data) -> io::Result<()> {
    if data.logins.len() > 500 || data.contacts.len() > 200 {
        return Err(invalid());
    }
    let mut ids = HashSet::new();
    for login in &data.logins {
        id(&login.id)?;
        if !ids.insert(login.id.as_str()) || origin(&login.origin)? != login.origin {
            return Err(invalid());
        }
        text(&login.username, 320, true)?;
        text(&login.password, 64 * 1024, false)?;
    }
    for contact in &data.contacts {
        id(&contact.id)?;
        if !ids.insert(contact.id.as_str()) { return Err(invalid()); }
        text(&contact.label, 320, false)?;
        fields(&contact.fields)?;
    }
    Ok(())
}

fn load(directory: &Path) -> io::Result<Data> {
    let file = match open_file(&directory.join(NAME), false) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Data::default()),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE || !bytes.starts_with(HEADER) { return Err(invalid()); }
    let mut plaintext = protect(&bytes[HEADER.len()..], true)?;
    let parsed = if plaintext.len() <= MAX_PLAIN {
        serde_json::from_slice(&plaintext).map_err(|_| invalid())
    } else { Err(invalid()) };
    plaintext.fill(0);
    let data: Data = parsed?;
    validate(&data)?;
    Ok(data)
}

fn save(directory: &Path, data: &Data) -> io::Result<()> {
    validate(data)?;
    let mut plaintext = serde_json::to_vec(data)?;
    if plaintext.len() > MAX_PLAIN {
        plaintext.fill(0);
        return Err(io::Error::other("The Browser vault is full"));
    }
    let encrypted = protect(&plaintext, false);
    plaintext.fill(0);
    let encrypted = encrypted?;
    let path = directory.join(format!(".autofill-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut temporary = OpenOptions::new().write(true).create_new(true).open(&path)?;
        temporary.write_all(HEADER)?;
        temporary.write_all(&encrypted)?;
        temporary.sync_all()?;
        drop(temporary);
        fs::rename(&path, directory.join(NAME))
    })();
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

fn metadata(login: &Login) -> Value {
    json!({"id":login.id,"origin":login.origin,"username":login.username,
        "createdAt":login.created_at,"updatedAt":login.updated_at})
}

fn contact_metadata(contact: &Contact) -> Value {
    json!({"id":contact.id,"label":contact.label,"createdAt":contact.created_at,"updatedAt":contact.updated_at})
}

pub(super) fn execute(directory: &Path, request: Request) -> Result<Value, String> {
    execute_inner(directory, request).map_err(|error| error.to_string())
}

/// Native menu metadata contains no login secret or contact field values.
pub(super) fn menu(directory: &Path, address: &str) -> io::Result<Vec<(String, String, bool)>> {
    let address = origin(address)?;
    let data = load(directory)?;
    Ok(data.logins.into_iter().filter(|entry| entry.origin == address)
        .map(|entry| (entry.id, entry.username, false))
        .chain(data.contacts.into_iter().map(|entry| (entry.id, entry.label, true))).collect())
}

/// Resolve only inside a validated native menu callback, never through the renderer bridge.
pub(super) fn resolve_fill(directory: &Path, key: &str, address: &str, contact: bool) -> io::Result<Value> {
    id(key)?;
    let address = origin(address)?;
    let data = load(directory)?;
    if contact {
        let entry = data.contacts.into_iter().find(|entry| entry.id == key)
            .ok_or_else(|| io::Error::other("The saved contact no longer exists"))?;
        Ok(json!({"kind":"contact","expectedOrigin":address,"fields":entry.fields}))
    } else {
        let entry = data.logins.into_iter().find(|entry| entry.id == key && entry.origin == address)
            .ok_or_else(|| io::Error::other("The saved login is unavailable for this site"))?;
        Ok(json!({"kind":"login","expectedOrigin":address,"username":entry.username,"password":entry.password}))
    }
}

fn execute_inner(directory: &Path, request: Request) -> io::Result<Value> {
    if matches!(request, Request::Status) {
        let result = protect(b"Hydra Browser vault check", false)
            .and_then(|encrypted| protect(&encrypted, true))
            .is_ok_and(|plain| plain == b"Hydra Browser vault check");
        return Ok(json!({"available":result}));
    }
    fs::create_dir_all(directory)?;
    let lock = open_file(&directory.join("autofill-vault.lock"), true)?;
    lock.lock()?;
    let mut data = load(directory)?;
    let result = match request {
        Request::Status => unreachable!(),
        Request::ListLogins => return Ok(Value::Array(data.logins.iter().map(metadata).collect())),
        Request::ListContacts => return Ok(Value::Array(data.contacts.iter().map(contact_metadata).collect())),
        Request::GetContact { id: key } => {
            id(&key)?;
            return data.contacts.iter().find(|contact| contact.id == key)
                .map_or(Ok(Value::Null), |contact| Ok(json!({"id":contact.id,"label":contact.label,
                    "fields":contact.fields,"createdAt":contact.created_at,"updatedAt":contact.updated_at})));
        }
        Request::SaveLogin { login } => {
            let address = origin(&login.origin)?;
            text(&login.username, 320, true)?;
            let now = timestamp();
            let existing = if let Some(key) = &login.id {
                id(key)?;
                Some(data.logins.iter().position(|entry| entry.id == *key)
                    .ok_or_else(|| io::Error::other("The saved login no longer exists"))?)
            } else { None };
            if data.logins.iter().enumerate().any(|(index, entry)| Some(index) != existing
                && entry.origin == address && entry.username == login.username) {
                return Err(io::Error::other("A login already exists for this website and username"));
            }
            let password = login.password.filter(|value| !value.is_empty())
                .or_else(|| existing.map(|index| data.logins[index].password.clone()))
                .ok_or_else(|| io::Error::other("Enter a password for the new login"))?;
            text(&password, 64 * 1024, false)?;
            let entry = Login {
                id: existing.map_or_else(|| uuid::Uuid::new_v4().to_string(), |index| data.logins[index].id.clone()),
                origin: address, username: login.username, password,
                created_at: existing.map_or_else(|| now.clone(), |index| data.logins[index].created_at.clone()),
                updated_at: now,
            };
            let result = metadata(&entry);
            if let Some(index) = existing { data.logins[index] = entry; } else { data.logins.push(entry); }
            result
        }
        Request::RemoveLogin { id: key } => {
            id(&key)?;
            let previous = data.logins.len();
            data.logins.retain(|entry| entry.id != key);
            json!(data.logins.len() != previous)
        }
        Request::SaveContact { contact } => {
            text(contact.label.trim(), 320, false)?;
            let normalized = contact.fields.into_iter().map(|(key, value)| {
                let value = value.trim().to_owned();
                let value = if key == "countryCode" { value.to_ascii_uppercase() } else { value };
                (key, value)
            }).collect();
            fields(&normalized)?;
            let existing = if let Some(key) = &contact.id {
                id(key)?;
                Some(data.contacts.iter().position(|entry| entry.id == *key)
                    .ok_or_else(|| io::Error::other("The saved contact no longer exists"))?)
            } else { None };
            let now = timestamp();
            let entry = Contact {
                id: existing.map_or_else(|| uuid::Uuid::new_v4().to_string(), |index| data.contacts[index].id.clone()),
                label: contact.label.trim().to_owned(), fields: normalized,
                created_at: existing.map_or_else(|| now.clone(), |index| data.contacts[index].created_at.clone()),
                updated_at: now,
            };
            let result = contact_metadata(&entry);
            if let Some(index) = existing { data.contacts[index] = entry; } else { data.contacts.push(entry); }
            result
        }
        Request::RemoveContact { id: key } => {
            id(&key)?;
            let previous = data.contacts.len();
            data.contacts.retain(|entry| entry.id != key);
            json!(data.contacts.len() != previous)
        }
    };
    save(directory, &data)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(directory: &Path, request: Value) -> Value {
        execute(directory, serde_json::from_value(request).unwrap()).unwrap()
    }

    #[test]
    fn passwords_and_contacts_remain_encrypted_and_edits_keep_the_secret() {
        let directory = tempfile::tempdir().unwrap();
        let directory = directory.path();
        assert_eq!(call(directory, json!({"operation":"status"}))["available"], true);
        let login = call(directory, json!({"operation":"saveLogin","login":{
            "origin":"https://fixture.invalid/path?private=1","username":"fixture-user","password":"synthetic-password"
        }}));
        let key = login["id"].as_str().unwrap();
        assert!(login.get("password").is_none());
        assert_eq!(login["origin"], "https://fixture.invalid");
        let contact = call(directory, json!({"operation":"saveContact","contact":{
            "label":"Fixture contact","fields":{"email":"synthetic@example.invalid","countryCode":"vn"}
        }}));
        let key_contact = contact["id"].as_str().unwrap();
        let bytes = fs::read(directory.join(NAME)).unwrap();
        for secret in ["synthetic-password", "fixture-user", "synthetic@example.invalid", "Fixture contact"] {
            assert!(!bytes.windows(secret.len()).any(|slice| slice == secret.as_bytes()));
        }
        let changed = call(directory, json!({"operation":"saveLogin","login":{
            "id":key,"origin":"https://fixture.invalid","username":"edited","password":""
        }}));
        assert!(changed.get("password").is_none());
        assert_eq!(load(directory).unwrap().logins[0].password, "synthetic-password");
        assert_eq!(call(directory, json!({"operation":"listLogins"})).as_array().unwrap().len(), 1);
        let loaded = call(directory, json!({"operation":"getContact","id":key_contact}));
        assert_eq!(loaded["fields"]["countryCode"], "VN");
        call(directory, json!({"operation":"removeLogin","id":key}));
        call(directory, json!({"operation":"removeContact","id":key_contact}));
        assert!(load(directory).unwrap().logins.is_empty());
        assert!(load(directory).unwrap().contacts.is_empty());
    }

    #[test]
    fn invalid_origin_unknown_fields_and_corrupt_vault_fail_without_overwriting() {
        let directory = tempfile::tempdir().unwrap();
        assert!(origin("file:///C:/private").is_err());
        assert!(origin("https://user:secret@example.invalid").is_err());
        assert!(fields(&BTreeMap::from([("password".into(), "invalid".into())])).is_err());
        fs::write(directory.path().join(NAME), b"invalid").unwrap();
        let result = execute(directory.path(), Request::ListLogins);
        assert!(result.is_err());
        assert_eq!(fs::read(directory.path().join(NAME)).unwrap(), b"invalid");
    }

    #[test]
    fn native_fill_resolves_exact_origin_without_exposing_secrets_in_menu_metadata() {
        let directory = tempfile::tempdir().unwrap();
        let login = call(directory.path(), json!({"operation":"saveLogin","login":{
            "origin":"https://fixture.invalid","username":"fixture-user","password":"synthetic-password"
        }}));
        let key = login["id"].as_str().unwrap();
        let entries = menu(directory.path(), "https://fixture.invalid").unwrap();
        assert_eq!(entries, vec![(key.into(), "fixture-user".into(), false)]);
        assert!(menu(directory.path(), "https://other.invalid").unwrap().is_empty());
        assert!(resolve_fill(directory.path(), key, "https://other.invalid", false).is_err());
        assert!(resolve_fill(directory.path(), key, "http://fixture.invalid", false).is_err());
        assert!(resolve_fill(directory.path(), key, "https://fixture.invalid:8443", false).is_err());
        assert_eq!(resolve_fill(directory.path(), key, "https://fixture.invalid", false).unwrap()["password"], "synthetic-password");
        assert!(serde_json::from_value::<Request>(json!({"operation":"resolveFill","id":key})).is_err());
    }

    #[test]
    fn concurrent_managers_preserve_each_other_records() {
        let directory = tempfile::tempdir().unwrap();
        let threads = (0..4).map(|index| {
            let profile = directory.path().to_owned();
            std::thread::spawn(move || {
                call(&profile, json!({"operation":"saveLogin","login":{
                    "origin":"https://fixture.invalid","username":format!("fixture-{index}"),"password":"Synthetic password"
                }}));
            })
        }).collect::<Vec<_>>();
        for thread in threads { thread.join().unwrap(); }
        assert_eq!(call(directory.path(), json!({"operation":"listLogins"})).as_array().unwrap().len(), 4);
    }
}
