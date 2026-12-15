//! Explicit certificate and private-key loading for the native HTTPS listener.

use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_rustls::{
    rustls::{
        self,
        pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
        server::ParsedCertificate,
        ServerConfig,
    },
    TlsAcceptor,
};

const MAX_CERTIFICATE_BYTES: u64 = 1024 * 1024;
const MAX_KEY_BYTES: u64 = 64 * 1024;

/// Files selected explicitly for the HTTPS listener.
pub(super) struct Credentials {
    pub cert: PathBuf,
    pub key: PathBuf,
}

/// Load a certificate chain and its matching private key before accepting connections.
pub(super) fn acceptor(credentials: &Credentials) -> io::Result<TlsAcceptor> {
    let certificate_pem = read(&credentials.cert, MAX_CERTIFICATE_BYTES)?;
    let certificates = CertificateDer::pem_slice_iter(&certificate_pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| invalid("TLS certificate chain is not usable PEM"))?;
    if certificates.is_empty() {
        return Err(invalid("TLS certificate chain is empty"));
    }
    for certificate in &certificates {
        ParsedCertificate::try_from(certificate)
            .map_err(|_| invalid("TLS certificate chain contains an invalid certificate"))?;
    }
    let mut key_pem = read(&credentials.key, MAX_KEY_BYTES)?;
    let keys = PrivateKeyDer::pem_slice_iter(&key_pem).collect::<Result<Vec<_>, _>>();
    key_pem.fill(0);
    let mut keys = keys.map_err(|_| invalid("TLS private key is not usable PEM"))?;
    if keys.len() != 1 {
        return Err(invalid("TLS key file must contain one private key"));
    }
    let key = keys.pop().expect("the key count was checked");
    let mut config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .map_err(|_| invalid("TLS protocol configuration is unavailable"))?
            .with_no_client_auth()
            .with_single_cert(certificates, key)
            .map_err(|_| invalid("TLS certificate and private key do not form a usable pair"))?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

fn read(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    if !path.metadata()?.is_file() {
        return Err(invalid("TLS credentials must be regular files"));
    }
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > limit {
        return Err(invalid(
            "TLS credential file is empty or exceeds its size limit",
        ));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.is_empty() || bytes.len() as u64 > limit {
        return Err(invalid(
            "TLS credential file is empty or exceeds its size limit",
        ));
    }
    Ok(bytes)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_reads_reject_nonfiles_empty_and_oversized_files() {
        let directory = tempfile::tempdir().unwrap();
        assert!(read(directory.path(), MAX_KEY_BYTES).is_err());
        let file = directory.path().join("key.pem");
        File::create(&file).unwrap();
        assert!(read(&file, MAX_KEY_BYTES).is_err());
        let oversized = File::create(&file).unwrap();
        oversized.set_len(MAX_KEY_BYTES + 1).unwrap();
        assert!(read(&file, MAX_KEY_BYTES).is_err());
    }
}
