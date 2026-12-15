//! Resolve the saved account route and refresh its listing outside the session lock.

use super::*;
use crate::{
    authorization::deepseek_account::RequestCredential, catalog::DEEPSEEK_ACCOUNT, deepseek,
    deepseek_account_catalog as account_catalog, profile::Snapshot,
};

struct Connection {
    config: account_catalog::Config,
    base: String,
    listing: account_catalog::ListingSettings,
    credential: Option<RequestCredential>,
}

impl Connection {
    fn load(
        settings: &Snapshot,
        credentials: &credentials::CredentialSnapshot<'_>,
    ) -> io::Result<Option<Self>> {
        let config = settings.deepseek_account_catalog();
        if !config.enabled {
            return Ok(None);
        }
        let base = config.protocol.base_url(credentials);
        let listing = config.listing(&base)?;
        let credential = settings
            .deepseek_account()
            .request_credential(credentials, &listing.url)?;
        Ok(Some(Self {
            config,
            base,
            listing,
            credential,
        }))
    }
}

pub(super) fn provider(
    settings: &Snapshot,
    credentials: &credentials::CredentialSnapshot<'_>,
    catalog: &account_catalog::Runtime,
    authorization: Arc<authorization::Runtime>,
    deepseek: Arc<deepseek::Runtime>,
) -> io::Result<Option<(deepseek::Provider, account_catalog::Catalog)>> {
    let Some(connection) = Connection::load(settings, credentials)? else {
        return Ok(None);
    };
    let Some(credential) = connection.credential else {
        return Ok(None);
    };
    let view = catalog.current(&connection.listing, Some(&credential.revision));
    let account = connection
        .config
        .catalog(&view, env!("CARGO_PKG_VERSION"), "hydra-harness");
    let config = connection.config.protocol_for(&account)?;
    let provider = deepseek::Provider::account(
        config,
        connection.base,
        authorization,
        deepseek,
        settings.request_image(),
    )
    .map_err(io::Error::other)?;
    Ok(Some((provider, account)))
}

impl Chat {
    pub(super) fn start_deepseek_account_refresh(self: &Arc<Self>) {
        if !self.native_plugins.enabled(NativePlugin::DeepSeekAccount) {
            return;
        }
        let weak = Arc::downgrade(self);
        self.deepseek_account.follow(move |_| {
            let chat = weak.upgrade();
            async move {
                let Some(chat) = chat else { return Ok(None) };
                chat.refresh_deepseek_account_settings(Some(DEEPSEEK_ACCOUNT), None)
                    .await
            }
        });
    }

    pub(super) async fn refresh_deepseek_account(
        &self,
        provider: Option<&str>,
        cancel: Option<watch::Receiver<bool>>,
    ) -> io::Result<()> {
        self.refresh_deepseek_account_settings(provider, cancel)
            .await
            .map(|_| ())
    }

    async fn refresh_deepseek_account_settings(
        &self,
        provider: Option<&str>,
        cancel: Option<watch::Receiver<bool>>,
    ) -> io::Result<Option<account_catalog::ListingSettings>> {
        if !self.native_plugins.enabled(NativePlugin::DeepSeekAccount)
            || self.closing.load(Ordering::Relaxed)
            || provider.is_some_and(|provider| provider != DEEPSEEK_ACCOUNT)
        {
            return Ok(None);
        }
        let settings = Arc::clone(&self.settings);
        let credentials = Arc::clone(&self.credentials);
        let revision = self.authorization.deepseek_revocation();
        let explicit = provider.is_some();
        let connection = tokio::task::spawn_blocking(move || {
            let settings = settings.snapshot();
            if !explicit && settings.default.provider != DEEPSEEK_ACCOUNT {
                return Ok(None);
            }
            Connection::load(&settings, &credentials.snapshot())
        })
        .await??;
        let Some(connection) = connection else {
            return Ok(None);
        };
        if revision.has_changed().unwrap_or(true) {
            return Ok(None);
        }
        let client = connection
            .config
            .protocol
            .listing_client(&self.deepseek)
            .map_err(io::Error::other)?;
        let (_request, pending) = watch::channel(false);
        let listing = connection.listing.clone();
        self.deepseek_account
            .view(
                connection.listing,
                connection
                    .credential
                    .map(|credential| (credential.revision, credential.headers)),
                client,
                cancel.unwrap_or(pending),
            )
            .await?;
        Ok(Some(listing))
    }
}
