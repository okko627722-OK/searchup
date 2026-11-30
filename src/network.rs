//! Blocking provider calls for the network workers and desktop keyring.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use ureq::{Agent, Body, Error, http::Response};
use url::Url;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Provider {
    Brave,
    Claude,
    Gemini,
    ChatGpt,
}

impl Provider {
    pub fn label(self) -> &'static str {
        match self {
            Self::Brave => "Brave Search",
            Self::Claude => "Claude",
            Self::Gemini => "Gemini",
            Self::ChatGpt => "ChatGPT",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Self::Claude => "claude-haiku-5-5",
            Self::Gemini => "gemini-4-hydrogen",
            Self::Brave | Self::ChatGpt => "",
        }
    }

    fn keyring_slot(self) -> &'static std::ffi::CStr {
        match self {
            Self::Brave => c"brave",
            Self::Claude => c"claude",
            Self::Gemini => c"gemini",
            Self::ChatGpt => c"chatgpt-session",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WebHit {
    pub title: String,
    pub description: String,
    pub site: String,
    pub url: String,
}

pub fn read_key(provider: Provider) -> Result<Option<String>, String> {
    if provider == Provider::ChatGpt {
        return Ok(None);
    }
    keyring::read(provider.keyring_slot())
}

pub fn store_key(provider: Provider, value: &str) -> Result<(), String> {
    let value = value.trim();
    if provider == Provider::ChatGpt {
        return if value.is_empty() {
            chatgpt::disconnect()
        } else {
            Err("Use Continue with ChatGPT to connect an account.".into())
        };
    }
    if value.is_empty() {
        return keyring::clear(provider.keyring_slot());
    }
    validate_key(provider, value)?;
    keyring::store(
        provider.keyring_slot(),
        &format!("SearchUp — {}", provider.label()),
        value,
    )
}

pub fn search_web(key: &str, query: &str) -> Result<Vec<WebHit>, String> {
    let provider = Provider::Brave;
    validate_key(provider, key)?;
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    if query.chars().count() > 600 || query.split_whitespace().count() > 75 {
        return Err("Brave Search accepts up to 600 characters and 75 words.".into());
    }
    let response = request(
        provider,
        agent(8)
            .get("https://api.search.brave.com/res/v1/web/search")
            .header("Accept", "application/json")
            .header("X-Subscription-Token", key)
            .query("q", query)
            .query("count", "8")
            .query("result_filter", "web")
            .query("text_decorations", "false")
            .call(),
    )?;
    let response: BraveResponse = read_json(provider, response)?;
    Ok(response
        .web
        .into_iter()
        .flat_map(|web| web.results)
        .filter_map(BravePage::into_hit)
        .take(8)
        .collect())
}

pub fn ask(provider: Provider, key: &str, model: &str, query: &str) -> Result<String, String> {
    let query = query.trim();
    if query.is_empty() || query.chars().count() > 6000 {
        return Err("Enter a question of up to 6,000 characters.".into());
    }
    if provider == Provider::ChatGpt {
        return chatgpt::ask(model, query);
    }
    if provider == Provider::Brave {
        return Err("Select an AI provider in Settings.".into());
    }
    validate_key(provider, key)?;
    let model = if model.trim().is_empty() {
        provider.default_model()
    } else {
        model.trim()
    };
    if model.len() > 120
        || !model
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err("Enter a model ID from the provider’s documentation.".into());
    }
    let http = agent(40);
    let response = match provider {
        Provider::Claude => http
            .post("https://api.anthropic.com/v1/messages")
            .header("Authorization", &format!("Bearer {key}"))
            .header("anthropic-version", "2026-10-21")
            .send_json(json!({
                "model": model,
                "max_tokens": 1000,
                "messages": [{"role": "user", "content": query}]
            })),
        Provider::Gemini => http
            .post(&format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
            ))
            .header("x-goog-api-key", key)
            .send_json(json!({
                "contents": [{"role": "user", "parts": [{"text": query}]}],
                "generationConfig": {"maxOutputTokens": 1800 }
            })),
        Provider::Brave | Provider::ChatGpt => unreachable!("handled before HTTP request"),
    };
    let result = read_json(provider, request(provider, response)?)?;
    let answer = answer_text(provider, &result);
    if answer.is_empty() {
        return Err(format!(
            "{} returned no text for this question.",
            provider.label()
        ));
    }
    Ok(answer)
}

fn answer_text(provider: Provider, response: &Value) -> String {
    let parts = if provider == Provider::Claude {
        response.get("content")
    } else {
        response.pointer("/candidates/0/content/parts")
    };
    parts
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|part| {
            if provider == Provider::Claude {
                part["type"] == "text"
            } else {
                part["thought"] != true
            }
        })
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
        .trim()
        .to_string()
}

#[derive(Deserialize)]
struct BraveResponse {
    web: Option<BraveWeb>,
}

#[derive(Deserialize)]
struct BraveWeb {
    #[serde(default)]
    results: Vec<BravePage>,
}

#[derive(Deserialize)]
struct BravePage {
    title: Option<String>,
    description: Option<String>,
    url: Option<String>,
}

impl BravePage {
    fn into_hit(self) -> Option<WebHit> {
        let url = Url::parse(self.url.as_deref()?).ok()?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        let site = url.host_str()?.to_owned();
        let title = self
            .title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or(&site);
        Some(WebHit {
            title: compact(title, 240),
            description: compact(self.description.as_deref().unwrap_or_default(), 400),
            site,
            url: url.into(),
        })
    }
}

fn compact(value: &str, limit: usize) -> String {
    let out = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = out.chars();
    let mut clipped: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        clipped.push('…');
    }
    clipped
}

fn validate_key(provider: Provider, value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err(format!("Add a {} API key in Settings.", provider.label()));
    }
    if value.len() > 1024 || value.bytes().any(|byte| !byte.is_ascii_graphic()) {
        return Err(format!("Enter a valid {} API key.", provider.label()));
    }
    Ok(())
}

fn agent(seconds: u64) -> Agent {
    Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(seconds)))
        .user_agent("SearchUp")
        .build()
        .into()
}

fn request(
    provider: Provider,
    result: Result<Response<Body>, Error>,
) -> Result<Response<Body>, String> {
    let name = provider.label();
    result.map_err(|error| match error {
        Error::StatusCode(401 | 403) => {
            format!("{name} rejected access. Check your connection or API key.")
        }
        Error::StatusCode(404) => format!("{name} could not find the requested model or endpoint."),
        Error::StatusCode(429) => {
            format!("{name} is rate-limited or out of quota. Check your usage and try again.")
        }
        Error::StatusCode(status) => format!("{name} returned HTTP {status}."),
        Error::Timeout(_) => format!("{name} took too long to respond."),
        _ => format!("Could not reach {name}."),
    })
}

fn read_json<T: serde::de::DeserializeOwned>(
    provider: Provider,
    mut response: Response<Body>,
) -> Result<T, String> {
    response
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_json()
        .map_err(|_| format!("{} returned an unreadable response.", provider.label()))
}

mod keyring {
    use std::{
        ffi::{CStr, CString, c_char, c_int, c_void},
        ptr::{null, null_mut},
        sync::OnceLock,
    };

    use gtk::glib::{self, ffi::GError, translate::from_glib_full};
    use libloading::Library;

    // SecretSchema is opaque to this adapter. libsecret owns its allocation and ABI.
    type Schema = c_void;
    type New = unsafe extern "C" fn(*const c_char, c_int, ...) -> *mut Schema;
    type Unref = unsafe extern "C" fn(*mut Schema);
    type Lookup =
        unsafe extern "C" fn(*const Schema, *mut c_void, *mut *mut GError, ...) -> *mut c_char;
    type Store = unsafe extern "C" fn(
        *const Schema,
        *const c_char,
        *const c_char,
        *const c_char,
        *mut c_void,
        *mut *mut GError,
        ...
    ) -> c_int;
    type Clear = unsafe extern "C" fn(*const Schema, *mut c_void, *mut *mut GError, ...) -> c_int;
    type Free = unsafe extern "C" fn(*mut c_char);

    struct Api {
        create: New,
        unref: Unref,
        lookup: Lookup,
        store: Store,
        clear: Clear,
        free: Free,
        _library: Library,
    }

    impl Api {
        fn load() -> Result<Self, String> {
            // SAFETY: Load only the distro-provided libsecret SONAME. Each symbol uses the
            // public libsecret-1 C ABI and the library handle outlives the copied functions.
            unsafe {
                let library = Library::new("libsecret-1.so.0")
                    .map_err(|_| "Install libsecret to use the desktop keyring.".to_string())?;
                let api = (|| -> Result<Self, libloading::Error> {
                    Ok(Self {
                        create: *library.get(b"secret_schema_new\0")?,
                        unref: *library.get(b"secret_schema_unref\0")?,
                        lookup: *library.get(b"secret_password_lookup_sync\0")?,
                        store: *library.get(b"secret_password_store_sync\0")?,
                        clear: *library.get(b"secret_password_clear_sync\0")?,
                        free: *library.get(b"secret_password_free\0")?,
                        _library: library,
                    })
                })();
                api.map_err(|_| {
                    "The installed libsecret does not support the desktop keyring.".into()
                })
            }
        }
    }

    fn api() -> Result<&'static Api, String> {
        static API: OnceLock<Result<Api, String>> = OnceLock::new();
        API.get_or_init(Api::load).as_ref().map_err(Clone::clone)
    }

    struct SecretSchema<'a> {
        raw: *mut Schema,
        api: &'a Api,
    }

    impl SecretSchema<'_> {
        fn new(api: &Api) -> Result<SecretSchema<'_>, String> {
            const ATTRIBUTE_STRING: c_int = 0;
            // SAFETY: The arguments are valid NUL-terminated names, integer ABI enum
            // values, and the required null pointer terminator.
            let raw = unsafe {
                (api.create)(
                    c"org.searchup.SearchUp.Credential".as_ptr(),
                    0,
                    c"provider".as_ptr(),
                    ATTRIBUTE_STRING,
                    null::<c_char>(),
                )
            };
            if raw.is_null() {
                return Err("Could not create the SearchUp keyring schema.".into());
            }
            Ok(SecretSchema { raw, api })
        }
    }

    impl Drop for SecretSchema<'_> {
        fn drop(&mut self) {
            // SAFETY: This wrapper owns the sole reference returned by secret_schema_new.
            unsafe { (self.api.unref)(self.raw) };
        }
    }

    fn check(error: *mut GError) -> Result<(), String> {
        if error.is_null() {
            return Ok(());
        }
        // SAFETY: On failure libsecret transfers ownership of the GError to the caller.
        let _: glib::Error = unsafe { from_glib_full(error) };
        Err("The desktop keyring is unavailable or locked.".into())
    }

    pub(super) fn read(slot: &CStr) -> Result<Option<String>, String> {
        let api = api()?;
        let schema = SecretSchema::new(api)?;
        let mut error = null_mut();
        // SAFETY: Schema, attribute name and search value remain live for the synchronous call.
        let password = unsafe {
            (api.lookup)(
                schema.raw,
                null_mut(),
                &mut error,
                c"provider".as_ptr(),
                slot.as_ptr(),
                null::<c_char>(),
            )
        };
        let result = if password.is_null() {
            Ok(None)
        } else {
            // SAFETY: Successful libsecret lookups return an owned C string.
            let value = unsafe { CStr::from_ptr(password).to_str().map(str::to_owned) };
            // SAFETY: Free the returned allocation using its matching libsecret API.
            unsafe { (api.free)(password) };
            value
                .map(Some)
                .map_err(|_| "The saved keyring entry is unreadable.".into())
        };
        check(error)?;
        result
    }

    pub(super) fn store(slot: &CStr, label: &str, value: &str) -> Result<(), String> {
        let api = api()?;
        let schema = SecretSchema::new(api)?;
        let label = CString::new(label).map_err(|_| "Invalid keyring label.")?;
        let value = CString::new(value).map_err(|_| "Invalid keyring entry.")?;
        let mut error = null_mut();
        // SAFETY: The strings and schema outlive this synchronous call. Null collection
        // selects the persistent default collection and null cancellable is allowed.
        let saved = unsafe {
            (api.store)(
                schema.raw,
                null(),
                label.as_ptr(),
                value.as_ptr(),
                null_mut(),
                &mut error,
                c"provider".as_ptr(),
                slot.as_ptr(),
                null::<c_char>(),
            )
        };
        check(error)?;
        if saved == 0 {
            return Err("The desktop keyring could not save the connection.".into());
        }
        Ok(())
    }

    pub(super) fn clear(slot: &CStr) -> Result<(), String> {
        let api = api()?;
        let schema = SecretSchema::new(api)?;
        let mut error = null_mut();
        // SAFETY: Same schema, attributes and terminator as read(). Removing a missing item
        // isn't an error. libsecret's clear operation only removes unlocked matches.
        unsafe {
            (api.clear)(
                schema.raw,
                null_mut(),
                &mut error,
                c"provider".as_ptr(),
                slot.as_ptr(),
                null::<c_char>(),
            );
        }
        check(error)?;
        if read(slot)?.is_some() {
            return Err("Unlock the desktop keyring to remove this connection.".into());
        }
        Ok(())
    }
}

pub use chatgpt::{chatgpt_account, connect_chatgpt};

mod chatgpt {
    use std::{
        collections::HashMap,
        io::{self, BufRead, BufReader, Read, Write},
        net::{Ipv4Addr, TcpListener, TcpStream},
        sync::{Mutex, MutexGuard, TryLockError},
        thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use gtk::{gio, glib};
    use ring::{
        digest::{SHA256, digest},
        rand::{SecureRandom, SystemRandom},
        signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents},
    };
    use serde::{Deserialize, Serialize, de::DeserializeOwned};
    use serde_json::{Value, json};
    use url::Url;

    use super::{Provider, agent, keyring, read_json, request};

    const ISSUER: &str = "https://auth.openai.com";
    const AUTHORIZE: &str = "https://auth.openai.com/api/accounts/authorize";
    const TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
    const REVOKE: &str = "https://auth.openai.com/api/accounts/oauth/revoke";
    const JWKS: &str = "https://auth.openai.com/.well-known/jwks.json";
    const RESOURCE: &str = "https://api.openai.com/v1";
    const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
    const SCOPES: &str =
        "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
    const CALLBACK: &str = "/auth/callback";
    const JWT_ERROR: &str = "ChatGPT could not verify the signed-in account.";
    const PROVIDER: Provider = Provider::ChatGpt;

    static SIGN_IN: Mutex<()> = Mutex::new(());
    static SESSION: Mutex<()> = Mutex::new(());

    // Keep the registration after sign-out so a later sign-in can reauthorize
    // the same client without creating another registration in ChatGPT.
    #[derive(Deserialize, Serialize)]
    struct Profile {
        client_id: String,
        subject: Option<String>,
        email: Option<String>,
        id_token: Option<String>,
        session: Option<Session>,
    }

    #[derive(Deserialize, Serialize)]
    struct Session {
        access_token: String,
        refresh_token: String,
        expires_at: u64,
    }

    #[derive(Deserialize)]
    struct TokenResponse {
        id_token: Option<String>,
        access_token: String,
        refresh_token: Option<String>,
        expires_in: u64,
        scope: Option<String>,
        token_type: String,
    }

    impl TokenResponse {
        fn session(&self, previously_granted: bool) -> Result<Option<Session>, String> {
            let has_grant = self.scope.as_deref().map_or(previously_granted, |scopes| {
                scopes
                    .split_ascii_whitespace()
                    .any(|scope| scope == PLAN_SCOPE)
            });
            if !has_grant {
                return Ok(None);
            }
            let refresh_token = self
                .refresh_token
                .as_ref()
                .filter(|token| !token.is_empty())
                .ok_or("ChatGPT did not return a renewable session.")?;
            if self.access_token.is_empty()
                || self.expires_in == 0
                || !self.token_type.eq_ignore_ascii_case("bearer")
            {
                return Err("ChatGPT returned an invalid access token.".into());
            }
            Ok(Some(Session {
                access_token: self.access_token.clone(),
                refresh_token: refresh_token.clone(),
                expires_at: epoch()?.saturating_add(self.expires_in),
            }))
        }
    }

    fn load_profile() -> Result<Option<Profile>, String> {
        keyring::read(PROVIDER.keyring_slot())?
            .map(|secret| {
                serde_json::from_str(&secret)
                    .map_err(|_| "SearchUp could not read the saved ChatGPT connection.".into())
            })
            .transpose()
    }

    fn save_profile(profile: &Profile) -> Result<(), String> {
        let json = serde_json::to_string(profile)
            .map_err(|_| "SearchUp could not save the ChatGPT connection.")?;
        keyring::store(PROVIDER.keyring_slot(), "SearchUp — ChatGPT", &json)
    }

    fn session_lock() -> Result<MutexGuard<'static, ()>, String> {
        SESSION
            .lock()
            .map_err(|_| "SearchUp could not access the ChatGPT connection.".into())
    }

    pub fn chatgpt_account() -> Result<Option<String>, String> {
        Ok(load_profile()?.and_then(|profile| {
            profile
                .session
                .map(|_| profile.email.unwrap_or_else(|| "ChatGPT account".into()))
        }))
    }

    pub fn connect_chatgpt() -> Result<(), String> {
        let _pending = match SIGN_IN.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::WouldBlock) => {
                return Err("ChatGPT sign-in is already in progress.".into());
            }
            Err(TryLockError::Poisoned(_)) => {
                return Err("Restart SearchUp and try signing in again.".into());
            }
        };
        let mut profile = {
            let _guard = session_lock()?;
            load_profile()?
        };
        let host = if let Some(host) = keyring::read(c"chatgpt-host")? {
            host
        } else {
            let host = format!("urn:uuid:{}", glib::uuid_string_random());
            keyring::store(c"chatgpt-host", "SearchUp — ChatGPT host", &host)?;
            host
        };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .map_err(|_| "Could not open the local ChatGPT sign-in callback.")?;
        listener
            .set_nonblocking(true)
            .map_err(|_| "Could not prepare the ChatGPT sign-in callback.")?;
        let redirect = format!(
            "http://{}{}",
            listener
                .local_addr()
                .map_err(|_| "Could not read the callback address.")?,
            CALLBACK
        );
        let state = random_secret()?;
        let nonce = random_secret()?;
        let verifier = random_secret()?;
        let challenge = URL_SAFE_NO_PAD.encode(digest(&SHA256, verifier.as_bytes()));
        let mut url = Url::parse(AUTHORIZE).expect("valid OpenAI authorization endpoint");
        {
            let client = profile
                .as_ref()
                .map_or("dynamic_agent_client", |profile| profile.client_id.as_str());
            let mut params = url.query_pairs_mut();
            params.extend_pairs([
                ("client_id", client),
                ("ext_agent_host_id", &host),
                ("response_type", "code"),
                ("redirect_uri", &redirect),
                ("scope", SCOPES),
                ("resource", RESOURCE),
                ("state", &state),
                ("nonce", &nonce),
                ("code_challenge_method", "S256"),
                ("code_challenge", &challenge),
            ]);
            if let Some(profile) = &profile {
                if let Some(id_token) = &profile.id_token {
                    params.append_pair("id_token_hint", id_token);
                    if profile.session.is_none() {
                        params.append_pair("prompt", "consent");
                    }
                }
            } else {
                params.append_pair("agent_name_hint", "SearchUp");
            }
        }
        let context = crate::desktop::cli_launch_context();
        gio::AppInfo::launch_default_for_uri(url.as_str(), Some(&context))
            .map_err(|_| "Could not open your browser for ChatGPT sign-in.")?;
        let callback = wait_for_callback(listener, &state)?;
        let _guard = session_lock()?;
        if let Some(existing) = &profile {
            if callback
                .client_id
                .as_ref()
                .is_some_and(|id| id != &existing.client_id)
            {
                return Err("ChatGPT returned a different account registration.".into());
            }
        } else {
            let client_id = callback
                .client_id
                .ok_or("ChatGPT did not return a client registration.")?;
            if !client_id.starts_with("oaiapp_")
                || client_id.len() > 256
                || !client_id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            {
                return Err("ChatGPT returned an invalid client registration.".into());
            }
            let registration = Profile {
                client_id,
                subject: None,
                email: None,
                id_token: None,
                session: None,
            };
            save_profile(&registration)?;
            profile = Some(registration);
        }
        let mut profile = profile.expect("client registration was loaded or issued");
        let tokens = exchange([
            ("grant_type", "authorization_code"),
            ("client_id", &profile.client_id),
            ("code", &callback.code),
            ("code_verifier", &verifier),
            ("redirect_uri", &redirect),
            ("resource", RESOURCE),
        ])
        .map_err(|error| error.message)?;
        let id_token = tokens.id_token.as_deref().ok_or(JWT_ERROR)?;
        let claims = verify_id_token(id_token, &profile.client_id, &nonce)?;
        if profile
            .subject
            .as_ref()
            .is_some_and(|sub| sub != &claims.sub)
        {
            return Err("The signed-in ChatGPT account differs from the saved account.".into());
        }
        profile.subject = Some(claims.sub);
        profile.email = claims.email;
        profile.id_token = tokens.id_token.clone();
        profile.session = tokens.session(false)?;
        save_profile(&profile)?;
        if profile.session.is_none() {
            return Err("ChatGPT plan usage wasn’t authorized. Connect again and allow it, or choose another provider.".into());
        }
        Ok(())
    }

    pub(super) fn disconnect() -> Result<(), String> {
        let _sign_in = SIGN_IN
            .try_lock()
            .map_err(|_| "Wait for the current ChatGPT sign-in to finish.")?;
        let _guard = session_lock()?;
        let Some(mut profile) = load_profile()? else {
            return Ok(());
        };
        let mut revoked = true;
        if let Some(session) = profile.session.take() {
            let http = agent(4);
            let revoke = || {
                http.post(REVOKE).send_form([
                    ("token", session.refresh_token.as_str()),
                    ("token_type_hint", "refresh_token"),
                    ("client_id", profile.client_id.as_str()),
                ])
            };
            let mut reply = revoke();
            if matches!(&reply, Err(ureq::Error::StatusCode(500..=599)))
                || matches!(&reply, Err(error) if !matches!(error, ureq::Error::StatusCode(_)))
            {
                thread::sleep(Duration::from_millis(250));
                reply = revoke();
            }
            revoked = reply.is_ok_and(|response| response.status() == 200);
        }
        profile.id_token = None;
        save_profile(&profile)?;
        if !revoked {
            return Err("Signed out on this device. Remove SearchUp in ChatGPT Settings to revoke access remotely.".into());
        }
        Ok(())
    }

    fn access_token() -> Result<String, String> {
        let _guard = session_lock()?;
        let mut profile = load_profile()?.ok_or("Connect a ChatGPT account in Settings.")?;
        let session = profile
            .session
            .as_ref()
            .ok_or("Connect your ChatGPT plan in Settings.")?;
        if session.expires_at > epoch()?.saturating_add(60) {
            return Ok(session.access_token.clone());
        }
        match exchange([
            ("grant_type", "refresh_token"),
            ("client_id", &profile.client_id),
            ("refresh_token", &session.refresh_token),
            ("resource", RESOURCE),
        ]) {
            Ok(tokens) => {
                profile.session = tokens.session(true)?;
                save_profile(&profile)?;
                profile
                    .session
                    .map(|session| session.access_token)
                    .ok_or("Connect your ChatGPT plan again in Settings.".into())
            }
            Err(error) if error.unusable_refresh => {
                profile.session = None;
                profile.id_token = None;
                save_profile(&profile)?;
                Err("Your ChatGPT session expired. Connect again in Settings.".into())
            }
            Err(error) => Err(error.message),
        }
    }

    struct ExchangeError {
        message: String,
        unusable_refresh: bool,
    }

    impl From<String> for ExchangeError {
        fn from(message: String) -> Self {
            Self {
                message,
                unusable_refresh: false,
            }
        }
    }

    fn exchange<const N: usize>(fields: [(&str, &str); N]) -> Result<TokenResponse, ExchangeError> {
        let response = request(
            PROVIDER,
            agent(12)
                .post(TOKEN)
                .config()
                .http_status_as_error(false)
                .build()
                .send_form(fields),
        )?;
        if response.status().is_success() {
            return read_json(PROVIDER, response).map_err(Into::into);
        }
        let status = response.status();
        let details: Value = read_json(PROVIDER, response).unwrap_or(Value::Null);
        let code = details["error"]
            .as_str()
            .or_else(|| details.pointer("/error/code").and_then(Value::as_str));
        let unusable_refresh = matches!(
            code,
            Some(
                "invalid_grant"
                    | "invalid_refresh_token"
                    | "token_expired"
                    | "refresh_token_expired"
                    | "refresh_token_invalidated"
                    | "refresh_token_reused"
            )
        );
        Err(ExchangeError {
            message: format!("ChatGPT sign-in could not finish (HTTP {status})."),
            unusable_refresh,
        })
    }

    fn random_secret() -> Result<String, String> {
        let mut bytes = [0u8; 32];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| "Could not generate a secure ChatGPT sign-in challenge.")?;
        Ok(URL_SAFE_NO_PAD.encode(bytes))
    }

    fn epoch() -> Result<u64, String> {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .map_err(|_| "Fix your system clock and try ChatGPT sign-in again.".into())
    }

    struct Callback {
        code: String,
        client_id: Option<String>,
    }

    fn wait_for_callback(listener: TcpListener, state: &str) -> Result<Callback, String> {
        let deadline = Instant::now() + Duration::from_secs(240);
        while Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    if let Some(result) = handle_callback(&mut stream, state) {
                        return result;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(100));
                }
                Err(_) => return Err("Could not accept the ChatGPT sign-in callback.".into()),
            }
        }
        Err("ChatGPT sign-in timed out. Try again in Settings.".into())
    }

    fn handle_callback(stream: &mut TcpStream, state: &str) -> Option<Result<Callback, String>> {
        let deadline = Some(Duration::from_secs(1));
        stream.set_read_timeout(deadline).ok()?;
        stream.set_write_timeout(deadline).ok()?;
        let target = read_http_target(stream).ok()?;
        let Some(callback) = callback_result(&target, state) else {
            respond(
                stream,
                "400 Bad Request",
                "Invalid SearchUp sign-in callback.",
            );
            return None;
        };
        respond(
            stream,
            "200 OK",
            "Return to SearchUp to see your sign-in status.",
        );
        Some(callback)
    }

    fn read_http_target(stream: &mut TcpStream) -> io::Result<String> {
        let mut reader = BufReader::new(stream.take(16 * 1024));
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let mut parts = line.split_ascii_whitespace();
        let (Some("GET"), Some(target), Some("HTTP/1.1" | "HTTP/1.0"), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid HTTP request",
            ));
        };
        let target = target.to_owned();
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Incomplete HTTP headers",
                ));
            }
            if line == "\r\n" || line == "\n" {
                return Ok(target);
            }
        }
    }

    fn callback_result(target: &str, state: &str) -> Option<Result<Callback, String>> {
        let (path, query) = target.split_once('?')?;
        if path != CALLBACK {
            return None;
        }
        let mut params = HashMap::new();
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            if params.insert(key, value.into_owned()).is_some() {
                return None;
            }
        }
        if params.get("state").map(String::as_str) != Some(state) {
            return None;
        }
        if params.contains_key("error") {
            return Some(Err(
                "ChatGPT authorization was declined or unavailable.".into()
            ));
        }
        Some(
            match params.remove("code").filter(|code| !code.is_empty()) {
                Some(code) => Ok(Callback {
                    code,
                    client_id: params.remove("client_id"),
                }),
                None => Err("ChatGPT did not return an authorization code.".into()),
            },
        )
    }

    fn respond(stream: &mut TcpStream, status: &str, body: &str) {
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    }

    #[derive(Deserialize)]
    struct JwtHeader {
        alg: String,
        kid: String,
        crit: Option<Vec<String>>,
    }

    #[derive(Deserialize)]
    struct Jwks {
        keys: Vec<Jwk>,
    }

    #[derive(Deserialize)]
    struct Jwk {
        kty: String,
        kid: String,
        alg: Option<String>,
        #[serde(rename = "use")]
        usage: Option<String>,
        n: Option<String>,
        e: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Audience {
        One(String),
        Many(Vec<String>),
    }

    #[derive(Deserialize)]
    struct Claims {
        iss: String,
        aud: Audience,
        azp: Option<String>,
        exp: u64,
        iat: u64,
        nbf: Option<u64>,
        nonce: String,
        sub: String,
        email: Option<String>,
    }

    fn verify_id_token(token: &str, client_id: &str, nonce: &str) -> Result<Claims, String> {
        let (input, signature) = token.rsplit_once('.').ok_or(JWT_ERROR)?;
        let (header, claims) = input.split_once('.').ok_or(JWT_ERROR)?;
        let header: JwtHeader = decode_json(header)?;
        if header.alg != "RS256" || header.crit.is_some() {
            return Err(JWT_ERROR.into());
        }
        let jwks: Jwks = read_json(PROVIDER, request(PROVIDER, agent(8).get(JWKS).call())?)?;
        let key = jwks
            .keys
            .iter()
            .find(|key| {
                key.kid == header.kid
                    && key.kty == "RSA"
                    && key.alg.as_deref().is_none_or(|alg| alg == "RS256")
                    && key.usage.as_deref().is_none_or(|usage| usage == "sig")
            })
            .ok_or(JWT_ERROR)?;
        let n = URL_SAFE_NO_PAD
            .decode(key.n.as_deref().ok_or(JWT_ERROR)?)
            .map_err(|_| JWT_ERROR)?;
        let e = URL_SAFE_NO_PAD
            .decode(key.e.as_deref().ok_or(JWT_ERROR)?)
            .map_err(|_| JWT_ERROR)?;
        let signature = URL_SAFE_NO_PAD.decode(signature).map_err(|_| JWT_ERROR)?;
        RsaPublicKeyComponents { n: &n, e: &e }
            .verify(&RSA_PKCS1_2048_8192_SHA256, input.as_bytes(), &signature)
            .map_err(|_| JWT_ERROR)?;
        let claims: Claims = decode_json(claims)?;
        validate_claims(&claims, client_id, nonce, epoch()?)?;
        Ok(claims)
    }

    fn validate_claims(
        claims: &Claims,
        client_id: &str,
        nonce: &str,
        now: u64,
    ) -> Result<(), String> {
        let audience_valid = match &claims.aud {
            Audience::One(aud) => aud == client_id,
            Audience::Many(aud) => aud.len() == 1 && aud[0] == client_id,
        };
        if claims.iss != ISSUER
            || !audience_valid
            || claims.azp.as_deref().is_some_and(|azp| azp != client_id)
            || claims.exp <= now
            || claims.iat > now.saturating_add(60)
            || claims.nbf.is_some_and(|nbf| nbf > now.saturating_add(60))
            || claims.nonce != nonce
            || claims.sub.is_empty()
        {
            return Err(JWT_ERROR.into());
        }
        Ok(())
    }

    fn decode_json<T: DeserializeOwned>(encoded: &str) -> Result<T, String> {
        let json = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| JWT_ERROR)?;
        serde_json::from_slice(&json).map_err(|_| JWT_ERROR.into())
    }

    #[derive(Clone, Debug, Deserialize)]
    struct ChatGptModel {
        slug: String,
        visibility: String,
    }

    fn models(token: &str) -> Result<Vec<ChatGptModel>, String> {
        #[derive(Deserialize)]
        struct ModelList {
            models: Vec<ChatGptModel>,
        }
        let response = request(
            PROVIDER,
            agent(8)
                .get(format!("{RESOURCE}/models"))
                .header("Authorization", format!("Bearer {token}"))
                .call(),
        )?;
        let list: ModelList = read_json(PROVIDER, response)?;
        Ok(list
            .models
            .into_iter()
            .filter(|item| item.visibility == "list")
            .collect())
    }

    pub(super) fn ask(model: &str, query: &str) -> Result<String, String> {
        let token = access_token()?;
        let selected;
        let model = if model.trim().is_empty() {
            selected = models(&token)?
                .into_iter()
                .next()
                .ok_or("Your ChatGPT plan returned no available models.")?;
            selected.slug.as_str()
        } else {
            model.trim()
        };
        let mut response = request(
            PROVIDER,
            agent(45)
                .post(format!("{RESOURCE}/responses"))
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "text/event-stream")
                .send_json(json!({
                    "model": model,
                    "input": [{"role": "user", "content": query}],
                    "instructions": "Answer the question clearly and concisely.",
                    "store": false,
                    "stream": true
                })),
        )?;
        let body = response
            .body_mut()
            .with_config()
            .limit(2 * 1024 * 1024)
            .reader();
        stream_text(BufReader::new(body))
    }

    fn stream_text(reader: impl BufRead) -> Result<String, String> {
        let mut answer = String::new();
        let mut data = String::new();
        for line in reader.lines() {
            let line = line.map_err(|_| "ChatGPT’s response stream was interrupted.")?;
            if let Some(value) = line.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(value.strip_prefix(' ').unwrap_or(value));
            } else if line.is_empty() && !data.is_empty() {
                if data == "[DONE]" {
                    break;
                }
                let event: Value = serde_json::from_str(&data)
                    .map_err(|_| "ChatGPT returned an unreadable response event.")?;
                data.clear();
                match event["type"].as_str() {
                    Some("response.output_text.delta" | "response.refusal.delta") => {
                        if let Some(delta) = event["delta"].as_str() {
                            answer.push_str(delta);
                        }
                    }
                    Some("response.completed") => {
                        if answer.trim().is_empty() {
                            return Err("ChatGPT returned no text for this question.".into());
                        }
                        return Ok(answer.trim().to_owned());
                    }
                    Some("response.incomplete") => {
                        return Err("ChatGPT’s response was incomplete.".into());
                    }
                    Some("response.failed" | "error") => {
                        return Err(stream_error(
                            event
                                .pointer("/response/error/code")
                                .or_else(|| event.get("code"))
                                .and_then(Value::as_str),
                        ));
                    }
                    _ => {}
                }
            }
        }
        Err("ChatGPT’s response ended before completion.".into())
    }

    fn stream_error(code: Option<&str>) -> String {
        match code {
            Some("subscription_sharing_usage_limit_exceeded") => {
                "Your ChatGPT plan limit was reached. Check ChatGPT Settings → Usage."
            }
            Some("subscription_sharing_user_not_eligible") => {
                "Your ChatGPT account or workspace is ineligible for plan sharing."
            }
            Some("subscription_sharing_usage_unavailable") => {
                "ChatGPT could not check plan usage. Try again later."
            }
            _ => "ChatGPT could not complete this request.",
        }
        .into()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn callback_ignores_unrelated_and_wrong_state_requests() {
            assert!(callback_result("/?code=a&state=s", "s").is_none());
            assert!(callback_result("/auth/callback?code=a&state=other", "s").is_none());
            assert!(callback_result("/auth/callback?code=a&state=s&state=s", "s").is_none());
            let expected =
                callback_result("/auth/callback?code=a&state=s&client_id=oaiapp_123", "s")
                    .unwrap()
                    .unwrap();
            assert_eq!(expected.client_id.as_deref(), Some("oaiapp_123"));
            assert!(
                callback_result("/auth/callback?error=access_denied&state=s", "s")
                    .unwrap()
                    .is_err()
            );
        }

        #[test]
        fn stream_requires_a_successful_terminal_event() {
            let data = b"event: x\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"Hello\"}\n\n";
            assert!(stream_text(&data[..]).is_err());
            let complete = [
                data.as_slice(),
                b"data: {\"type\":\"response.completed\"}\n\n",
            ]
            .concat();
            assert_eq!(stream_text(complete.as_slice()).unwrap(), "Hello");
        }

        #[test]
        fn identity_claims_require_matching_audience_nonce_and_expiry() {
            let claims = Claims {
                iss: ISSUER.into(),
                aud: Audience::One("client".into()),
                azp: None,
                exp: 110,
                iat: 90,
                nbf: None,
                nonce: "nonce".into(),
                sub: "user".into(),
                email: None,
            };
            assert!(validate_claims(&claims, "client", "nonce", 100).is_ok());
            assert!(validate_claims(&claims, "other", "nonce", 100).is_err());
            assert!(validate_claims(&claims, "client", "other", 100).is_err());
            assert!(validate_claims(&claims, "client", "nonce", 110).is_err());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brave_hits_allow_only_browser_urls_without_credentials() {
        let response: BraveResponse = serde_json::from_value(json!({ "web": {"results": [
            {"url":"file:///etc/passwd","title":"File"},
            {"url":"https://user@example.com/","title":"Credential"},
            {"url":"https://example.com/path","title":"A title","description":"A  description\nwith spaces"}
        ] }})).unwrap();
        let hits: Vec<_> = response
            .web
            .unwrap()
            .results
            .into_iter()
            .filter_map(BravePage::into_hit)
            .collect();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].description, "A description with spaces");
        assert_eq!(hits[0].site, "example.com");
    }

    #[test]
    fn answers_exclude_non_text_and_thought_blocks() {
        let claude = json!({"content": [
            {"type": "thinking", "text": "Internal"},
            {"type": "text", "text": "Answer"}
        ]});
        assert_eq!(answer_text(Provider::Claude, &claude), "Answer");
        let gemini = json!({"candidates":[{"content":{"parts":[
            {"thought":true, "text":"Internal"},
            {"text":"Answer"}
        ]}}]});
        assert_eq!(answer_text(Provider::Gemini, &gemini), "Answer");
    }
}
