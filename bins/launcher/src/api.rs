// SPDX-License-Identifier: GPL-3.0-or-later
//! Client of the server's launcher API (M2 spec section 5). Calls block; the window runs them
//! on a worker thread.

use std::time::Duration;

use nw_protocol::launcher_api::{
    DISCORD_AUTHORIZE_URL, DISCORD_CODE_PATH, DISCORD_POLL_PATH, DISCORD_START_PATH, DiscordCode,
    DiscordPoll, DiscordPollReply, DiscordStart, ErrorBody, INFO_PATH, LAYERS_PATH, LOGIN_PATH,
    LOGOUT_PATH, LauncherInfo, LauncherSession, LayerWishes, LayersReply, NEWS_SOURCE_PATH,
    NewsSource, PLAY_PATH, PasswordCredentials, PlayReply, REGISTER_PATH, RecoveryCodes,
    TOTP_BEGIN_PATH, TOTP_CONFIRM_PATH, TOTP_OFF_PATH, TOTP_PATH, TotpCode, TotpSetup, TotpStatus,
};
use reqwest::blocking::{Client, RequestBuilder};
use reqwest::{StatusCode, Url};
use serde::de::DeserializeOwned;

use crate::server::{api_host, api_host_name, api_port};

/// Time limit of one call.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(15);

/// A failed call.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// The server could not be reached.
    #[error("server unreachable: {0}")]
    Unreachable(#[source] reqwest::Error),
    /// The server refused the call.
    #[error("{message}")]
    Server {
        /// HTTP status.
        status: u16,
        /// Error code from the body.
        code: String,
        /// Error text from the body.
        message: String,
    },
    /// The reply is not the expected JSON.
    #[error("server reply is not valid: {0}")]
    BadReply(#[source] reqwest::Error),
    /// The server sent a login link that is not Discord's login page.
    #[error("the server sent a login link that is not Discord's login page: {0}")]
    NotDiscord(String),
}

/// The Discord login page from a server reply. Only `https://discord.com/oauth2/authorize` with a
/// query is accepted, so a server cannot make the launcher open another program or page (review
/// finding 1).
pub fn discord_login_page(authorize_url: &str) -> Result<Url, ApiError> {
    let not_discord = || ApiError::NotDiscord(authorize_url.to_owned());
    let page = Url::parse(authorize_url).map_err(|_| not_discord())?;
    let mut without_query = page.clone();
    without_query.set_query(None);
    if page.fragment().is_none() && without_query.as_str() == DISCORD_AUTHORIZE_URL {
        Ok(page)
    } else {
        Err(not_discord())
    }
}

/// The launcher API of one server.
#[derive(Debug, Clone)]
pub struct LauncherApi {
    base: String,
    client: Client,
}

impl LauncherApi {
    /// A client for the API at `base` (for example `https://login.example.org`). Needs the
    /// process crypto provider ([`crate::install_crypto_provider`]).
    pub fn new(base: String) -> Result<Self, ApiError> {
        // A redirect could send the launcher, and its token, to another host (review finding 10).
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(CALL_TIMEOUT)
            .build()
            .map_err(ApiError::Unreachable)?;
        Ok(Self { base, client })
    }

    /// The API host and port as typed, for example `login.example.org` or
    /// `login.example.org:8443`.
    pub fn host(&self) -> &str {
        api_host(&self.base)
    }

    /// The API host name without the port, for example `login.example.org`.
    pub fn host_name(&self) -> &str {
        api_host_name(&self.base)
    }

    /// The API's HTTPS port. The server answers its Amazon names on it too.
    pub fn port(&self) -> u16 {
        api_port(&self.base)
    }

    /// Server name, login mode and launch arguments.
    pub fn info(&self) -> Result<LauncherInfo, ApiError> {
        self.call(self.client.get(self.url(INFO_PATH)))
    }

    /// The server's news feed address, asked within `time_limit`. `None` when the server has no
    /// news: it names no feed, or it is an older server without the news path (`404`).
    pub fn news_source(&self, time_limit: Duration) -> Result<Option<String>, ApiError> {
        let request = self
            .client
            .get(self.url(NEWS_SOURCE_PATH))
            .timeout(time_limit);
        let source: Option<NewsSource> = self.call_new(request)?;
        Ok(source.and_then(|source| source.news_url))
    }

    /// The live layers of the server's worlds; none on an older server without layers (`404`).
    pub fn layers(&self) -> Result<LayersReply, ApiError> {
        let reply = self.call_new(self.client.get(self.url(LAYERS_PATH)))?;
        Ok(reply.unwrap_or_default())
    }

    /// Tells the server the player's wish for the layers, before [`Self::play`].
    pub fn wish_layers(&self, launcher_token: &str, wishes: &LayerWishes) -> Result<(), ApiError> {
        self.tell(
            self.client
                .post(self.url(LAYERS_PATH))
                .bearer_auth(launcher_token)
                .json(wishes),
        )
    }

    /// Makes a password account and logs in.
    pub fn register(&self, credentials: &PasswordCredentials) -> Result<LauncherSession, ApiError> {
        self.call(self.client.post(self.url(REGISTER_PATH)).json(credentials))
    }

    /// Logs in with a password.
    pub fn login(&self, credentials: &PasswordCredentials) -> Result<LauncherSession, ApiError> {
        self.call(self.client.post(self.url(LOGIN_PATH)).json(credentials))
    }

    /// A game session key for one client start.
    pub fn play(&self, launcher_token: &str) -> Result<PlayReply, ApiError> {
        self.call(
            self.client
                .post(self.url(PLAY_PATH))
                .bearer_auth(launcher_token),
        )
    }

    /// Ends the launcher session.
    pub fn logout(&self, launcher_token: &str) -> Result<(), ApiError> {
        self.tell(
            self.client
                .post(self.url(LOGOUT_PATH))
                .bearer_auth(launcher_token),
        )
    }

    /// Starts a Discord login.
    pub fn discord_start(&self) -> Result<DiscordStart, ApiError> {
        self.call(self.client.post(self.url(DISCORD_START_PATH)))
    }

    /// Asks whether a Discord login finished.
    pub fn discord_poll(&self, state: &str) -> Result<DiscordPollReply, ApiError> {
        let body = DiscordPoll {
            state: state.to_owned(),
        };
        self.call(self.client.post(self.url(DISCORD_POLL_PATH)).json(&body))
    }

    /// Ends a Discord login that waits for the authenticator code (`code_needed`).
    pub fn discord_code(&self, state: &str, code: &str) -> Result<LauncherSession, ApiError> {
        let body = DiscordCode {
            state: state.to_owned(),
            code: code.to_owned(),
        };
        self.call(self.client.post(self.url(DISCORD_CODE_PATH)).json(&body))
    }

    /// Whether the account has an authenticator, and its recovery codes left.
    pub fn totp_status(&self, launcher_token: &str) -> Result<TotpStatus, ApiError> {
        self.call(
            self.client
                .get(self.url(TOTP_PATH))
                .bearer_auth(launcher_token),
        )
    }

    /// Makes a new authenticator secret, for the app.
    pub fn totp_begin(&self, launcher_token: &str) -> Result<TotpSetup, ApiError> {
        self.call(
            self.client
                .post(self.url(TOTP_BEGIN_PATH))
                .bearer_auth(launcher_token),
        )
    }

    /// Turns the authenticator on with a code of the app; gives the recovery codes.
    pub fn totp_confirm(
        &self,
        launcher_token: &str,
        code: &str,
    ) -> Result<RecoveryCodes, ApiError> {
        self.call(
            self.client
                .post(self.url(TOTP_CONFIRM_PATH))
                .bearer_auth(launcher_token)
                .json(&TotpCode {
                    code: code.to_owned(),
                }),
        )
    }

    /// Turns the authenticator off with a code of the app or a recovery code.
    pub fn totp_off(&self, launcher_token: &str, code: &str) -> Result<(), ApiError> {
        self.tell(
            self.client
                .post(self.url(TOTP_OFF_PATH))
                .bearer_auth(launcher_token)
                .json(&TotpCode {
                    code: code.to_owned(),
                }),
        )
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn call<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, ApiError> {
        let response = request.send().map_err(ApiError::Unreachable)?;
        check_status(response)?.json().map_err(ApiError::BadReply)
    }

    /// A call of a path that older servers do not have: their `404` gives `None`.
    fn call_new<T: DeserializeOwned>(
        &self,
        request: RequestBuilder,
    ) -> Result<Option<T>, ApiError> {
        let response = request.send().map_err(ApiError::Unreachable)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let reply = check_status(response)?.json().map_err(ApiError::BadReply)?;
        Ok(Some(reply))
    }

    /// A call whose reply has no body.
    fn tell(&self, request: RequestBuilder) -> Result<(), ApiError> {
        let response = request.send().map_err(ApiError::Unreachable)?;
        check_status(response).map(drop)
    }
}

fn check_status(
    response: reqwest::blocking::Response,
) -> Result<reqwest::blocking::Response, ApiError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body: ErrorBody = response.json().map_err(ApiError::BadReply)?;
    Err(ApiError::Server {
        status: status.as_u16(),
        code: body.code,
        message: body.message,
    })
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::Redirect;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use nw_protocol::aws_mirror::{AwsMirror, CLIENT_PING_PORT};
    use nw_protocol::launcher_api::{AuthMode, DISCORD_AUTHORIZE_URL};

    use super::*;
    use crate::test_server::serve;

    const TOKEN: &str = "launcher-token";
    const KEY: &str = "game-session-key";
    const EXPIRES_AT: i64 = 1_760_400_000;
    /// Route that the redirect test sends the launcher to.
    const ELSEWHERE_PATH: &str = "/launcher/elsewhere";

    fn session() -> LauncherSession {
        LauncherSession {
            launcher_token: TOKEN.to_owned(),
            expires_at: EXPIRES_AT,
        }
    }

    fn fake_info() -> Json<LauncherInfo> {
        Json(LauncherInfo {
            server_name: "Fake".to_owned(),
            auth_mode: AuthMode::Password,
            allow_registration: true,
            launch_arguments: Vec::new(),
            aws_mirror: AwsMirror {
                hosts: Vec::new(),
                certificate_pem: String::new(),
                ping_port: CLIENT_PING_PORT,
            },
        })
    }

    /// A fake launcher API; returns its base URL.
    fn fake_server() -> String {
        serve(
            Router::new()
                .route(INFO_PATH, get(|| async { fake_info() }))
                .route(LOGIN_PATH, post(|| async { Json(session()) }))
                .route(
                    PLAY_PATH,
                    post(|headers: HeaderMap| async move {
                        let bearer = format!("Bearer {TOKEN}");
                        if headers
                            .get("authorization")
                            .and_then(|value| value.to_str().ok())
                            == Some(bearer.as_str())
                        {
                            Ok(Json(PlayReply {
                                game_session_key: KEY.to_owned(),
                            }))
                        } else {
                            Err((
                                StatusCode::UNAUTHORIZED,
                                Json(ErrorBody {
                                    code: "no_session".to_owned(),
                                    message: "log in again".to_owned(),
                                }),
                            ))
                        }
                    }),
                ),
        )
    }

    #[test]
    fn calls_parse_replies_and_errors() {
        crate::install_crypto_provider();
        let api = LauncherApi::new(fake_server()).expect("client");
        assert_eq!(api.info().expect("info").server_name, "Fake");
        let credentials = PasswordCredentials {
            username: "ada".to_owned(),
            password: "password-ok".to_owned(),
            totp_code: None,
        };
        assert_eq!(api.login(&credentials).expect("login"), session());
        assert_eq!(api.play(TOKEN).expect("play").game_session_key, KEY);
        match api.play("other") {
            Err(ApiError::Server { status, code, .. }) => {
                assert_eq!((status, code.as_str()), (401, "no_session"));
            }
            other => panic!("expected a server error, got {other:?}"),
        }
    }

    #[test]
    fn the_authenticator_calls_send_the_token_and_the_code() {
        crate::install_crypto_provider();
        const SECRET: &str = "JBSWY3DPEHPK3PXP";
        const GOOD_CODE: &str = "123456";
        let checked = |headers: &HeaderMap| {
            headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                == Some(format!("Bearer {TOKEN}").as_str())
        };
        let wrong = || {
            (
                StatusCode::UNAUTHORIZED,
                Json(ErrorBody {
                    code: "totp_wrong".to_owned(),
                    message: "wrong code".to_owned(),
                }),
            )
        };
        let base = serve(
            Router::new()
                .route(
                    TOTP_PATH,
                    get(move |headers: HeaderMap| async move {
                        Json(TotpStatus {
                            active: checked(&headers),
                            recovery_codes_left: 3,
                        })
                    }),
                )
                .route(
                    TOTP_BEGIN_PATH,
                    post(|| async {
                        Json(TotpSetup {
                            secret: SECRET.to_owned(),
                            otpauth_uri: format!("otpauth://totp/x?secret={SECRET}"),
                        })
                    }),
                )
                .route(
                    TOTP_CONFIRM_PATH,
                    post(move |Json(body): Json<TotpCode>| async move {
                        if body.code == GOOD_CODE {
                            Ok(Json(RecoveryCodes {
                                codes: vec!["AAAA-BBBB-CCCC-DDDD".to_owned()],
                            }))
                        } else {
                            Err(wrong())
                        }
                    }),
                )
                .route(TOTP_OFF_PATH, post(|| async { StatusCode::NO_CONTENT }))
                .route(
                    DISCORD_CODE_PATH,
                    post(move |Json(body): Json<DiscordCode>| async move {
                        if body.state == "attempt" && body.code == GOOD_CODE {
                            Ok(Json(session()))
                        } else {
                            Err(wrong())
                        }
                    }),
                ),
        );
        let api = LauncherApi::new(base).expect("client");
        assert_eq!(
            api.totp_status(TOKEN).expect("status"),
            TotpStatus {
                active: true,
                recovery_codes_left: 3,
            }
        );
        assert_eq!(api.totp_begin(TOKEN).expect("begin").secret, SECRET);
        assert_eq!(
            api.totp_confirm(TOKEN, GOOD_CODE)
                .expect("confirm")
                .codes
                .len(),
            1
        );
        assert!(matches!(
            api.totp_confirm(TOKEN, "000000"),
            Err(ApiError::Server { code, .. }) if code == "totp_wrong"
        ));
        api.totp_off(TOKEN, GOOD_CODE).expect("off");
        assert_eq!(
            api.discord_code("attempt", GOOD_CODE).expect("session"),
            session()
        );
        assert!(api.discord_code("attempt", "000000").is_err());
    }

    #[test]
    fn the_news_source_is_read_and_an_older_server_has_none() {
        crate::install_crypto_provider();
        const FEED: &str = "https://example.org/api/news?target=launcher";
        let with_feed = serve(Router::new().route(
            NEWS_SOURCE_PATH,
            get(|| async {
                Json(NewsSource {
                    news_url: Some(FEED.to_owned()),
                })
            }),
        ));
        let api = LauncherApi::new(with_feed).expect("client");
        assert_eq!(
            api.news_source(CALL_TIMEOUT).expect("source").as_deref(),
            Some(FEED)
        );
        let without_feed = serve(Router::new().route(
            NEWS_SOURCE_PATH,
            get(|| async { Json(NewsSource { news_url: None }) }),
        ));
        let api = LauncherApi::new(without_feed).expect("client");
        assert_eq!(api.news_source(CALL_TIMEOUT).expect("source"), None);
        let older = LauncherApi::new(fake_server()).expect("client");
        assert_eq!(older.news_source(CALL_TIMEOUT).expect("source"), None);
    }

    #[test]
    fn redirects_are_not_followed() {
        crate::install_crypto_provider();
        let base = serve(
            Router::new()
                .route(
                    INFO_PATH,
                    get(|| async { Redirect::temporary(ELSEWHERE_PATH) }),
                )
                .route(ELSEWHERE_PATH, get(|| async { fake_info() })),
        );
        let api = LauncherApi::new(base).expect("client");
        assert!(api.info().is_err());
    }

    #[test]
    fn only_discord_login_pages_are_opened() {
        let good = format!("{DISCORD_AUTHORIZE_URL}?response_type=code&state=abc");
        assert_eq!(discord_login_page(&good).expect("discord").as_str(), good);
        for bad in [
            r"\\host\share\x.exe",
            "file:///C:/Windows/System32/calc.exe",
            "http://discord.com/oauth2/authorize?state=abc",
            "https://discord.com.example.org/oauth2/authorize",
            "https://user@discord.com/oauth2/authorize",
            "https://discord.com:8443/oauth2/authorize",
            "https://discord.com/oauth2/authorize/../../evil",
            "https://discord.com/oauth2/authorize#fragment",
        ] {
            assert!(
                matches!(discord_login_page(bad), Err(ApiError::NotDiscord(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn unreachable_server_is_reported() {
        crate::install_crypto_provider();
        let api = LauncherApi::new("http://127.0.0.1:9".to_owned()).expect("client");
        assert!(matches!(api.info(), Err(ApiError::Unreachable(_))));
    }
}
