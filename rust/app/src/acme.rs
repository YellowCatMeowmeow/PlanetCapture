use atomicwrites::{AllowOverwrite, AtomicFile};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use rcgen::{
    CertificateParams, DnType, KeyPair, PKCS_RSA_SHA256, PublicKeyData, RsaKeySize, SanType,
    SigningKey,
};
use reqwest::Method;
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::redirect::Policy;
use rsa::RsaPublicKey;
use rsa::pkcs1::DecodeRsaPublicKey;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use x509_parser::extensions::GeneralName;
use x509_parser::parse_x509_certificate;

const PRODUCTION_DIRECTORY: &str = "https://acme-v02.api.letsencrypt.org/directory";
const STAGING_DIRECTORY: &str = "https://acme-staging-v02.api.letsencrypt.org/directory";
const PRODUCTION_COOLDOWN_SECONDS: i64 = 3600;
const STAGING_COOLDOWN_SECONDS: i64 = 60;
const SHORT_LIVED_RENEW_BEFORE_HOURS: i64 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AcmeEnvironment {
    Production,
    Staging,
}

impl AcmeEnvironment {
    pub const fn directory_url(self) -> &'static str {
        match self {
            Self::Production => PRODUCTION_DIRECTORY,
            Self::Staging => STAGING_DIRECTORY,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Production => "production",
            Self::Staging => "staging",
        }
    }

    const fn base_cooldown_seconds(self) -> i64 {
        match self {
            Self::Production => PRODUCTION_COOLDOWN_SECONDS,
            Self::Staging => STAGING_COOLDOWN_SECONDS,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AcmeIssueRequest {
    pub host: String,
    pub validation_port: u16,
    pub environment: AcmeEnvironment,
    pub storage_root: PathBuf,
    pub consent: bool,
    pub timeout: Duration,
    pub cancel: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcmeIdentity {
    pub host: String,
    pub environment: AcmeEnvironment,
    pub certificate_chain_der: Vec<Vec<u8>>,
    pub private_key_der: Vec<u8>,
    pub issued_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub short_lived: bool,
}

impl AcmeIdentity {
    pub fn needs_renewal(&self, now: DateTime<Utc>) -> bool {
        let renew_at = if self.short_lived {
            self.expires_at - ChronoDuration::hours(SHORT_LIVED_RENEW_BEFORE_HOURS)
        } else {
            self.expires_at - ChronoDuration::days(30)
        };
        now >= renew_at
    }

    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        now >= self.expires_at
    }
}

#[derive(Debug, Clone)]
pub struct AcmeError {
    pub message: String,
    pub retry_after_seconds: Option<i64>,
}

impl AcmeError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retry_after_seconds: None,
        }
    }

    fn retry_after(message: impl Into<String>, retry_after_seconds: i64) -> Self {
        Self {
            message: message.into(),
            retry_after_seconds: Some(retry_after_seconds),
        }
    }
}

impl std::fmt::Display for AcmeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for AcmeError {}

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    fn replay_nonce(&self) -> Option<String> {
        self.header("replay-nonce").map(str::to_owned)
    }
}

pub trait AcmeTransport: Send + Sync {
    fn request(&self, request: &HttpRequest) -> Result<HttpResponse, AcmeError>;
}

pub struct ReqwestAcmeTransport {
    client: Client,
}

impl ReqwestAcmeTransport {
    pub fn new(timeout: Duration) -> Result<Self, AcmeError> {
        Self::build(timeout)
    }

    fn build(timeout: Duration) -> Result<Self, AcmeError> {
        let builder = Client::builder()
            .https_only(true)
            .redirect(Policy::none())
            .timeout(timeout)
            .user_agent("PlanetCapture-Rust-ACME/1.1");
        Ok(Self {
            client: builder
                .build()
                .map_err(|error| AcmeError::new(format!("无法建立 ACME TLS 客户端：{error}")))?,
        })
    }
}

impl AcmeTransport for ReqwestAcmeTransport {
    fn request(&self, request: &HttpRequest) -> Result<HttpResponse, AcmeError> {
        let method = Method::from_bytes(request.method.as_bytes())
            .map_err(|error| AcmeError::new(format!("ACME HTTP 方法无效：{error}")))?;
        let mut builder = self.client.request(method, &request.url);
        let mut headers = HeaderMap::new();
        for (name, value) in &request.headers {
            headers.insert(
                HeaderName::from_bytes(name.as_bytes())
                    .map_err(|error| AcmeError::new(format!("ACME 请求头无效：{error}")))?,
                HeaderValue::from_str(value)
                    .map_err(|error| AcmeError::new(format!("ACME 请求头值无效：{error}")))?,
            );
        }
        builder = builder.headers(headers);
        if !request.body.is_empty() {
            builder = builder.body(request.body.clone());
        }
        let response = builder
            .send()
            .map_err(|error| AcmeError::new(format!("ACME 网络请求失败：{error}")))?;
        let status = response.status().as_u16();
        let mut response_headers = HashMap::new();
        for (name, value) in response.headers() {
            if let Ok(value) = value.to_str() {
                response_headers.insert(name.as_str().to_ascii_lowercase(), value.to_owned());
            }
        }
        let body = response
            .bytes()
            .map_err(|error| AcmeError::new(format!("无法读取 ACME 响应：{error}")))?
            .to_vec();
        Ok(HttpResponse {
            status,
            headers: response_headers,
            body,
        })
    }
}

#[derive(Debug, Clone)]
struct Directory {
    new_nonce: String,
    new_account: String,
    new_order: String,
    short_lived_profile: bool,
}

impl Directory {
    fn parse(directory_url: &str, response: &HttpResponse) -> Result<Self, AcmeError> {
        if response.status != 200 {
            return Err(http_error("读取 ACME 目录", response));
        }
        let value: Value = serde_json::from_slice(&response.body)
            .map_err(|error| AcmeError::new(format!("ACME 目录 JSON 无效：{error}")))?;
        let new_nonce = endpoint_value(&value, "newNonce")?;
        let new_account = endpoint_value(&value, "newAccount")?;
        let new_order = endpoint_value(&value, "newOrder")?;
        validate_endpoint_origin(directory_url, &new_nonce)?;
        validate_endpoint_origin(directory_url, &new_account)?;
        validate_endpoint_origin(directory_url, &new_order)?;
        let short_lived_profile = value
            .get("meta")
            .and_then(|meta| meta.get("profiles"))
            .and_then(|profiles| profiles.get("shortlived"))
            .is_some();
        Ok(Self {
            new_nonce,
            new_account,
            new_order,
            short_lived_profile,
        })
    }
}

pub fn issue_certificate(request: &AcmeIssueRequest) -> Result<AcmeIdentity, AcmeError> {
    validate_request(request)?;
    if let Some(remaining) = cooldown_remaining(request)? {
        return Err(AcmeError::retry_after(
            format!("ACME 失败冷却中，还需等待约 {remaining} 秒"),
            remaining,
        ));
    }
    let transport = ReqwestAcmeTransport::new(request.timeout)?;
    let result = issue_with_transport(
        request,
        &transport,
        request.environment.directory_url(),
        false,
    );
    if let Err(error) = &result {
        record_failure_cooldown(request, error)?;
    }
    result
}

pub fn load_identity(
    storage_root: &Path,
    environment: AcmeEnvironment,
    host: &str,
) -> Result<Option<AcmeIdentity>, AcmeError> {
    let path = identity_path(storage_root, environment);
    if !path.is_file() {
        return Ok(None);
    }
    let protected =
        fs::read(&path).map_err(|error| AcmeError::new(format!("无法读取 ACME 身份：{error}")))?;
    let bytes = unprotect_bytes(&protected)?;
    let identity: AcmeIdentity = serde_json::from_slice(&bytes)
        .map_err(|error| AcmeError::new(format!("ACME 身份格式无效：{error}")))?;
    if identity.environment != environment || !identity.host.eq_ignore_ascii_case(host) {
        return Ok(None);
    }
    Ok(Some(identity))
}

pub fn issue_with_transport(
    request: &AcmeIssueRequest,
    transport: &dyn AcmeTransport,
    directory_url: &str,
    allow_custom_directory: bool,
) -> Result<AcmeIdentity, AcmeError> {
    validate_request(request)?;
    validate_directory_url(request.environment, directory_url, allow_custom_directory)?;
    let directory_response = transport.request(&HttpRequest {
        method: "GET".to_owned(),
        url: directory_url.to_owned(),
        headers: HashMap::new(),
        body: Vec::new(),
    })?;
    let directory = Directory::parse(directory_url, &directory_response)?;
    let account_key = load_or_create_account_key(request)?;
    let mut nonce = fetch_nonce(transport, &directory)?;

    let account_payload = json!({
        "termsOfServiceAgreed": true,
        "onlyReturnExisting": false
    });
    let account_response = signed_post(
        transport,
        &directory.new_account,
        &directory.new_nonce,
        &account_key,
        None,
        &mut nonce,
        Some(&account_payload),
    )?;
    if !matches!(account_response.status, 200 | 201) {
        return Err(http_error("登记 ACME 账户", &account_response));
    }
    let kid = account_response
        .header("location")
        .ok_or_else(|| AcmeError::new("ACME 账户响应缺少 Location"))?
        .to_owned();
    validate_endpoint_origin(directory_url, &kid)?;

    let identifier_type = if request.host.parse::<IpAddr>().is_ok() {
        "ip"
    } else {
        "dns"
    };
    let mut order_payload = json!({
        "identifiers": [{
            "type": identifier_type,
            "value": request.host
        }]
    });
    if directory.short_lived_profile {
        order_payload["profile"] = Value::String("shortlived".to_owned());
    }
    let order_response = signed_post(
        transport,
        &directory.new_order,
        &directory.new_nonce,
        &account_key,
        Some(&kid),
        &mut nonce,
        Some(&order_payload),
    )?;
    if !matches!(order_response.status, 200 | 201) {
        return Err(http_error("创建 ACME 订单", &order_response));
    }
    let mut order: Value = serde_json::from_slice(&order_response.body)
        .map_err(|error| AcmeError::new(format!("ACME 订单 JSON 无效：{error}")))?;
    let order_url = order_response
        .header("location")
        .ok_or_else(|| AcmeError::new("ACME 订单响应缺少 Location"))?
        .to_owned();
    validate_endpoint_origin(directory_url, &order_url)?;

    let authorizations = order
        .get("authorizations")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| AcmeError::new("ACME 订单缺少授权 URL"))?;
    for authorization in authorizations {
        let authorization_url = authorization
            .as_str()
            .ok_or_else(|| AcmeError::new("ACME 授权 URL 无效"))?;
        complete_http01_authorization(
            request,
            transport,
            directory_url,
            &directory.new_nonce,
            &account_key,
            &kid,
            &mut nonce,
            authorization_url,
        )?;
    }

    let certificate_key = KeyPair::generate_rsa_for(&PKCS_RSA_SHA256, RsaKeySize::_2048)
        .map_err(|error| AcmeError::new(format!("无法生成证书 RSA 密钥：{error}")))?;
    let csr_der = create_csr(request, &certificate_key)?;
    let short_lived = directory.short_lived_profile;
    let finalize_url = order
        .get("finalize")
        .and_then(Value::as_str)
        .ok_or_else(|| AcmeError::new("ACME 订单缺少 finalize URL"))?;
    let finalize_response = signed_post(
        transport,
        finalize_url,
        &directory.new_nonce,
        &account_key,
        Some(&kid),
        &mut nonce,
        Some(&json!({"csr": URL_SAFE_NO_PAD.encode(csr_der)})),
    )?;
    if !matches!(finalize_response.status, 200 | 202) {
        return Err(http_error("提交 ACME CSR", &finalize_response));
    }
    order = serde_json::from_slice(&finalize_response.body)
        .map_err(|error| AcmeError::new(format!("ACME finalize JSON 无效：{error}")))?;
    order = poll_order(
        request.timeout,
        &request.cancel,
        transport,
        directory_url,
        &directory.new_nonce,
        &account_key,
        &kid,
        &mut nonce,
        &order_url,
        order,
    )?;
    let certificate_url = order
        .get("certificate")
        .and_then(Value::as_str)
        .ok_or_else(|| AcmeError::new("ACME 有效订单缺少证书 URL"))?;
    let certificate_response = signed_post(
        transport,
        certificate_url,
        &directory.new_nonce,
        &account_key,
        Some(&kid),
        &mut nonce,
        None,
    )?;
    if certificate_response.status != 200 {
        return Err(http_error("下载 ACME 证书", &certificate_response));
    }
    let certificate_chain = parse_certificate_chain(&certificate_response.body)?;
    let identity =
        validate_issued_certificate(request, certificate_key, certificate_chain, short_lived)?;
    save_identity(request, &identity)?;
    clear_cooldown(request)?;
    Ok(identity)
}

#[allow(clippy::too_many_arguments)]
fn complete_http01_authorization(
    request: &AcmeIssueRequest,
    transport: &dyn AcmeTransport,
    directory_url: &str,
    nonce_url: &str,
    account_key: &KeyPair,
    kid: &str,
    nonce: &mut String,
    authorization_url: &str,
) -> Result<(), AcmeError> {
    ensure_not_cancelled(request)?;
    validate_endpoint_origin(directory_url, authorization_url)?;
    let authorization_response = signed_post(
        transport,
        authorization_url,
        nonce_url,
        account_key,
        Some(kid),
        nonce,
        None,
    )?;
    if authorization_response.status != 200 {
        return Err(http_error("读取 ACME 授权", &authorization_response));
    }
    let mut authorization: Value = serde_json::from_slice(&authorization_response.body)
        .map_err(|error| AcmeError::new(format!("ACME 授权 JSON 无效：{error}")))?;
    if authorization.get("status").and_then(Value::as_str) == Some("valid") {
        return Ok(());
    }
    let challenge = authorization
        .get("challenges")
        .and_then(Value::as_array)
        .and_then(|challenges| {
            challenges
                .iter()
                .find(|challenge| challenge.get("type").and_then(Value::as_str) == Some("http-01"))
        })
        .cloned()
        .ok_or_else(|| AcmeError::new("ACME 授权未提供 HTTP-01 挑战"))?;
    let challenge_url = challenge
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| AcmeError::new("ACME HTTP-01 挑战缺少 URL"))?;
    validate_endpoint_origin(directory_url, challenge_url)?;
    let token = challenge
        .get("token")
        .and_then(Value::as_str)
        .filter(|token| {
            !token.is_empty()
                && token
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
        .ok_or_else(|| AcmeError::new("ACME HTTP-01 令牌无效"))?;
    let key_authorization = format!("{token}.{}", jwk_thumbprint(account_key)?);
    let server = Http01Server::start(
        request.validation_port,
        &request.host,
        token,
        &key_authorization,
    )?;
    let challenge_response = signed_post(
        transport,
        challenge_url,
        nonce_url,
        account_key,
        Some(kid),
        nonce,
        Some(&json!({})),
    )?;
    if !matches!(challenge_response.status, 200 | 202) {
        return Err(http_error("提交 ACME HTTP-01 挑战", &challenge_response));
    }
    let deadline = Instant::now() + request.timeout.min(Duration::from_secs(180));
    loop {
        ensure_not_cancelled(request)?;
        if Instant::now() >= deadline {
            return Err(AcmeError::new("等待 ACME HTTP-01 授权超时"));
        }
        thread::sleep(Duration::from_millis(500));
        let response = signed_post(
            transport,
            authorization_url,
            nonce_url,
            account_key,
            Some(kid),
            nonce,
            None,
        )?;
        if response.status != 200 {
            return Err(http_error("轮询 ACME 授权", &response));
        }
        authorization = serde_json::from_slice(&response.body)
            .map_err(|error| AcmeError::new(format!("ACME 授权 JSON 无效：{error}")))?;
        match authorization.get("status").and_then(Value::as_str) {
            Some("valid") => {
                drop(server);
                return Ok(());
            }
            Some("invalid") => {
                return Err(AcmeError::new(format!(
                    "ACME HTTP-01 授权失败：{}",
                    authorization
                        .get("error")
                        .and_then(|error| error.get("detail"))
                        .and_then(Value::as_str)
                        .unwrap_or("CA 未提供原因")
                )));
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn poll_order(
    timeout: Duration,
    cancel: &AtomicBool,
    transport: &dyn AcmeTransport,
    directory_url: &str,
    nonce_url: &str,
    account_key: &KeyPair,
    kid: &str,
    nonce: &mut String,
    order_url: &str,
    initial: Value,
) -> Result<Value, AcmeError> {
    let deadline = Instant::now() + timeout;
    let mut order = initial;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(AcmeError::new("ACME 申请已取消"));
        }
        match order.get("status").and_then(Value::as_str) {
            Some("valid") => return Ok(order),
            Some("invalid") => {
                return Err(AcmeError::new(format!(
                    "ACME 订单失败：{}",
                    order
                        .get("error")
                        .and_then(|error| error.get("detail"))
                        .and_then(Value::as_str)
                        .unwrap_or("CA 未提供原因")
                )));
            }
            _ => {}
        }
        if Instant::now() >= deadline {
            return Err(AcmeError::new("等待 ACME 订单完成超时"));
        }
        thread::sleep(Duration::from_secs(1));
        validate_endpoint_origin(directory_url, order_url)?;
        let response = signed_post(
            transport,
            order_url,
            nonce_url,
            account_key,
            Some(kid),
            nonce,
            None,
        )?;
        if response.status != 200 {
            return Err(http_error("轮询 ACME 订单", &response));
        }
        order = serde_json::from_slice(&response.body)
            .map_err(|error| AcmeError::new(format!("ACME 订单 JSON 无效：{error}")))?;
    }
}

fn create_csr(request: &AcmeIssueRequest, certificate_key: &KeyPair) -> Result<Vec<u8>, AcmeError> {
    let mut parameters = CertificateParams::new(vec![request.host.clone()])
        .map_err(|error| AcmeError::new(format!("无法建立 ACME CSR：{error}")))?;
    parameters
        .distinguished_name
        .push(DnType::CommonName, request.host.clone());
    parameters.subject_alt_names = vec![if let Ok(ip) = request.host.parse::<IpAddr>() {
        SanType::IpAddress(ip)
    } else {
        SanType::DnsName(
            request
                .host
                .clone()
                .try_into()
                .map_err(|error| AcmeError::new(format!("ACME DNS 名称无效：{error}")))?,
        )
    }];
    let csr = parameters
        .serialize_request(certificate_key)
        .map_err(|error| AcmeError::new(format!("无法生成 ACME CSR：{error}")))?;
    Ok(csr.der().to_vec())
}

fn validate_issued_certificate(
    request: &AcmeIssueRequest,
    certificate_key: KeyPair,
    chain: Vec<Vec<u8>>,
    short_lived: bool,
) -> Result<AcmeIdentity, AcmeError> {
    let leaf = chain
        .first()
        .ok_or_else(|| AcmeError::new("ACME 未返回证书"))?;
    let (_, certificate) = parse_x509_certificate(leaf)
        .map_err(|error| AcmeError::new(format!("ACME 叶证书无法解析：{error}")))?;
    let now = Utc::now();
    let not_after = DateTime::from_timestamp(certificate.validity().not_after.timestamp(), 0)
        .ok_or_else(|| AcmeError::new("ACME 证书到期时间无效"))?;
    if not_after <= now {
        return Err(AcmeError::new("ACME 返回的证书已经过期"));
    }
    if certificate.tbs_certificate.subject_pki.raw != certificate_key.subject_public_key_info() {
        return Err(AcmeError::new("ACME 返回证书与本地证书私钥不匹配"));
    }
    let host_matches = certificate
        .subject_alternative_name()
        .ok()
        .flatten()
        .is_some_and(|extension| {
            extension.value.general_names.iter().any(|name| match name {
                GeneralName::DNSName(value) => value.eq_ignore_ascii_case(&request.host),
                GeneralName::IPAddress(bytes) => {
                    parse_ip_bytes(bytes).is_some_and(|ip| ip.to_string() == request.host)
                }
                _ => false,
            })
        });
    if !host_matches {
        return Err(AcmeError::new(format!(
            "ACME 证书 SAN 不包含 {}",
            request.host
        )));
    }
    Ok(AcmeIdentity {
        host: request.host.clone(),
        environment: request.environment,
        certificate_chain_der: chain,
        private_key_der: certificate_key.serialize_der(),
        issued_at: now,
        expires_at: not_after,
        short_lived,
    })
}

fn parse_ip_bytes(bytes: &[u8]) -> Option<IpAddr> {
    match bytes.len() {
        4 => Some(IpAddr::from(<[u8; 4]>::try_from(bytes).ok()?)),
        16 => Some(IpAddr::from(<[u8; 16]>::try_from(bytes).ok()?)),
        _ => None,
    }
}

fn signed_post(
    transport: &dyn AcmeTransport,
    url: &str,
    nonce_url: &str,
    account_key: &KeyPair,
    kid: Option<&str>,
    nonce: &mut String,
    payload: Option<&Value>,
) -> Result<HttpResponse, AcmeError> {
    for attempt in 0..2 {
        let body = jws_body(account_key, kid, nonce, url, payload)?;
        let response = transport.request(&HttpRequest {
            method: "POST".to_owned(),
            url: url.to_owned(),
            headers: HashMap::from([
                (
                    "content-type".to_owned(),
                    "application/jose+json".to_owned(),
                ),
                (
                    "accept".to_owned(),
                    "application/json, application/problem+json, application/pem-certificate-chain"
                        .to_owned(),
                ),
            ]),
            body,
        })?;
        if let Some(next_nonce) = response.replay_nonce() {
            *nonce = next_nonce;
        }
        let bad_nonce = response.status == 400
            && serde_json::from_slice::<Value>(&response.body)
                .ok()
                .and_then(|value| value.get("type").and_then(Value::as_str).map(str::to_owned))
                .is_some_and(|kind| kind.ends_with(":badNonce"));
        if bad_nonce && attempt == 0 {
            *nonce = fetch_nonce_url(transport, nonce_url)?;
            continue;
        }
        return Ok(response);
    }
    Err(AcmeError::new("ACME nonce 重试失败"))
}

fn jws_body(
    key: &KeyPair,
    kid: Option<&str>,
    nonce: &str,
    url: &str,
    payload: Option<&Value>,
) -> Result<Vec<u8>, AcmeError> {
    let mut protected = serde_json::Map::new();
    protected.insert("alg".to_owned(), Value::String("RS256".to_owned()));
    protected.insert("nonce".to_owned(), Value::String(nonce.to_owned()));
    protected.insert("url".to_owned(), Value::String(url.to_owned()));
    if let Some(kid) = kid {
        protected.insert("kid".to_owned(), Value::String(kid.to_owned()));
    } else {
        protected.insert("jwk".to_owned(), rsa_jwk(key)?);
    }
    let protected_bytes = serde_json::to_vec(&Value::Object(protected))
        .map_err(|error| AcmeError::new(format!("无法序列化 ACME JWS：{error}")))?;
    let protected64 = URL_SAFE_NO_PAD.encode(protected_bytes);
    let payload64 = payload
        .map(|value| {
            serde_json::to_vec(value)
                .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
                .map_err(|error| AcmeError::new(format!("无法序列化 ACME 载荷：{error}")))
        })
        .transpose()?
        .unwrap_or_default();
    let signing_input = format!("{protected64}.{payload64}");
    let signature = key
        .sign(signing_input.as_bytes())
        .map_err(|error| AcmeError::new(format!("无法签名 ACME JWS：{error}")))?;
    serde_json::to_vec(&json!({
        "protected": protected64,
        "payload": payload64,
        "signature": URL_SAFE_NO_PAD.encode(signature)
    }))
    .map_err(|error| AcmeError::new(format!("无法序列化 ACME 请求：{error}")))
}

fn rsa_jwk(key: &KeyPair) -> Result<Value, AcmeError> {
    let public = RsaPublicKey::from_pkcs1_der(key.der_bytes())
        .map_err(|error| AcmeError::new(format!("无法读取 ACME RSA 公钥：{error}")))?;
    use rsa::traits::PublicKeyParts;
    Ok(json!({
        "e": URL_SAFE_NO_PAD.encode(public.e().to_bytes_be()),
        "kty": "RSA",
        "n": URL_SAFE_NO_PAD.encode(public.n().to_bytes_be())
    }))
}

fn jwk_thumbprint(key: &KeyPair) -> Result<String, AcmeError> {
    let jwk = rsa_jwk(key)?;
    let canonical = format!(
        "{{\"e\":\"{}\",\"kty\":\"RSA\",\"n\":\"{}\"}}",
        jwk["e"].as_str().unwrap_or_default(),
        jwk["n"].as_str().unwrap_or_default()
    );
    Ok(URL_SAFE_NO_PAD.encode(Sha256::digest(canonical.as_bytes())))
}

fn fetch_nonce(transport: &dyn AcmeTransport, directory: &Directory) -> Result<String, AcmeError> {
    fetch_nonce_url(transport, &directory.new_nonce)
}

fn fetch_nonce_url(transport: &dyn AcmeTransport, url: &str) -> Result<String, AcmeError> {
    let response = transport.request(&HttpRequest {
        method: "HEAD".to_owned(),
        url: url.to_owned(),
        headers: HashMap::new(),
        body: Vec::new(),
    })?;
    if !matches!(response.status, 200 | 204) {
        return Err(http_error("获取 ACME nonce", &response));
    }
    response
        .replay_nonce()
        .ok_or_else(|| AcmeError::new("ACME nonce 响应缺少 Replay-Nonce"))
}

fn load_or_create_account_key(request: &AcmeIssueRequest) -> Result<KeyPair, AcmeError> {
    let path = account_key_path(&request.storage_root, request.environment);
    if path.is_file() {
        let protected = fs::read(&path)
            .map_err(|error| AcmeError::new(format!("无法读取 ACME 账户密钥：{error}")))?;
        let bytes = unprotect_bytes(&protected)?;
        return key_from_pkcs8(&bytes);
    }
    let key = KeyPair::generate_rsa_for(&PKCS_RSA_SHA256, RsaKeySize::_2048)
        .map_err(|error| AcmeError::new(format!("无法生成 ACME 账户 RSA 密钥：{error}")))?;
    save_protected(&path, &key.serialize_der())?;
    Ok(key)
}

fn key_from_pkcs8(bytes: &[u8]) -> Result<KeyPair, AcmeError> {
    use rustls::pki_types::PrivatePkcs8KeyDer;
    let key = PrivatePkcs8KeyDer::from(bytes.to_vec());
    KeyPair::from_pkcs8_der_and_sign_algo(&key, &PKCS_RSA_SHA256)
        .map_err(|error| AcmeError::new(format!("ACME RSA 私钥无效：{error}")))
}

fn save_identity(request: &AcmeIssueRequest, identity: &AcmeIdentity) -> Result<(), AcmeError> {
    let bytes = serde_json::to_vec(identity)
        .map_err(|error| AcmeError::new(format!("无法序列化 ACME 身份：{error}")))?;
    save_protected(
        &identity_path(&request.storage_root, request.environment),
        &bytes,
    )
}

fn save_protected(path: &Path, bytes: &[u8]) -> Result<(), AcmeError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| AcmeError::new(format!("无法建立 ACME 状态目录：{error}")))?;
    }
    let protected = protect_bytes(bytes)?;
    AtomicFile::new(path, AllowOverwrite)
        .write(|file| file.write_all(&protected))
        .map_err(|error| AcmeError::new(format!("无法保存 ACME 受保护身份：{error}")))
}

fn account_key_path(storage_root: &Path, environment: AcmeEnvironment) -> PathBuf {
    storage_root
        .join("acme")
        .join(environment.label())
        .join("account-key.dpapi")
}

fn identity_path(storage_root: &Path, environment: AcmeEnvironment) -> PathBuf {
    storage_root
        .join("acme")
        .join(environment.label())
        .join("identity.dpapi")
}

fn cooldown_path(storage_root: &Path, environment: AcmeEnvironment) -> PathBuf {
    storage_root
        .join("acme")
        .join(environment.label())
        .join("retry-after.json")
}

fn cooldown_remaining(request: &AcmeIssueRequest) -> Result<Option<i64>, AcmeError> {
    let path = cooldown_path(&request.storage_root, request.environment);
    let Ok(bytes) = fs::read(&path) else {
        return Ok(None);
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        let _ = fs::remove_file(path);
        return Ok(None);
    };
    let retry_at = value.get("retryAt").and_then(Value::as_i64).unwrap_or(0);
    let remaining = retry_at - Utc::now().timestamp();
    Ok((remaining > 0).then_some(remaining))
}

fn record_failure_cooldown(request: &AcmeIssueRequest, error: &AcmeError) -> Result<(), AcmeError> {
    let seconds = error
        .retry_after_seconds
        .unwrap_or(request.environment.base_cooldown_seconds())
        .max(request.environment.base_cooldown_seconds());
    let path = cooldown_path(&request.storage_root, request.environment);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| AcmeError::new(format!("无法建立 ACME 冷却目录：{error}")))?;
    }
    let value = json!({
        "retryAt": Utc::now().timestamp() + seconds,
        "message": error.message
    });
    let bytes = serde_json::to_vec_pretty(&value)
        .map_err(|serialize| AcmeError::new(format!("无法序列化 ACME 冷却：{serialize}")))?;
    AtomicFile::new(&path, AllowOverwrite)
        .write(|file| file.write_all(&bytes))
        .map_err(|io| AcmeError::new(format!("无法保存 ACME 冷却：{io}")))
}

fn clear_cooldown(request: &AcmeIssueRequest) -> Result<(), AcmeError> {
    let path = cooldown_path(&request.storage_root, request.environment);
    if path.is_file() {
        fs::remove_file(path)
            .map_err(|error| AcmeError::new(format!("无法清除 ACME 冷却：{error}")))?;
    }
    Ok(())
}

fn validate_request(request: &AcmeIssueRequest) -> Result<(), AcmeError> {
    ensure_not_cancelled(request)?;
    if !request.consent {
        return Err(AcmeError::new("必须确认 CA 服务条款与证书透明度记录"));
    }
    if request.validation_port == 0 || request.timeout < Duration::from_secs(10) {
        return Err(AcmeError::new("ACME 验证端口或超时无效"));
    }
    validate_host(&request.host)
}

fn ensure_not_cancelled(request: &AcmeIssueRequest) -> Result<(), AcmeError> {
    if request.cancel.load(Ordering::Acquire) {
        Err(AcmeError::new("ACME 申请已取消"))
    } else {
        Ok(())
    }
}

fn validate_host(host: &str) -> Result<(), AcmeError> {
    if host.parse::<IpAddr>().is_ok() {
        return Ok(());
    }
    let host = host.trim_end_matches('.');
    if host.is_empty()
        || host.len() > 253
        || !host.contains('.')
        || host.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    {
        return Err(AcmeError::new("ACME 证书地址必须是公网 IP 或 DNS 域名"));
    }
    Ok(())
}

fn validate_directory_url(
    environment: AcmeEnvironment,
    value: &str,
    allow_custom: bool,
) -> Result<(), AcmeError> {
    if allow_custom {
        let url = reqwest::Url::parse(value)
            .map_err(|error| AcmeError::new(format!("ACME 测试目录 URL 无效：{error}")))?;
        if url.scheme() != "https" {
            return Err(AcmeError::new("ACME 测试目录必须使用 HTTPS"));
        }
        return Ok(());
    }
    if value != environment.directory_url() {
        return Err(AcmeError::new("ACME 目录地址不在允许范围内"));
    }
    Ok(())
}

fn validate_endpoint_origin(directory_url: &str, endpoint: &str) -> Result<(), AcmeError> {
    let directory = reqwest::Url::parse(directory_url)
        .map_err(|error| AcmeError::new(format!("ACME 目录 URL 无效：{error}")))?;
    let endpoint = reqwest::Url::parse(endpoint)
        .map_err(|error| AcmeError::new(format!("ACME 端点 URL 无效：{error}")))?;
    if endpoint.scheme() != "https"
        || endpoint.scheme() != directory.scheme()
        || endpoint.host_str() != directory.host_str()
        || endpoint.port_or_known_default() != directory.port_or_known_default()
    {
        return Err(AcmeError::new("ACME 端点来源与目录不一致"));
    }
    Ok(())
}

fn endpoint_value(value: &Value, name: &str) -> Result<String, AcmeError> {
    value
        .get(name)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| AcmeError::new(format!("ACME 目录缺少 {name}")))
}

fn http_error(operation: &str, response: &HttpResponse) -> AcmeError {
    let detail = serde_json::from_slice::<Value>(&response.body)
        .ok()
        .and_then(|value| {
            value
                .get("detail")
                .or_else(|| value.get("type"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| String::from_utf8_lossy(&response.body).trim().to_owned());
    let mut error = AcmeError::new(format!(
        "{operation}失败（HTTP {}）：{}",
        response.status,
        if detail.is_empty() {
            "CA 未提供原因"
        } else {
            &detail
        }
    ));
    error.retry_after_seconds = response.header("retry-after").and_then(parse_retry_after);
    error
}

fn parse_retry_after(value: &str) -> Option<i64> {
    if let Ok(seconds) = value.parse::<i64>() {
        return Some(seconds);
    }
    DateTime::parse_from_rfc2822(value)
        .ok()
        .map(|time| (time.with_timezone(&Utc) - Utc::now()).num_seconds())
        .filter(|seconds| *seconds > 0)
}

fn parse_certificate_chain(body: &[u8]) -> Result<Vec<Vec<u8>>, AcmeError> {
    if body.starts_with(b"-----BEGIN") {
        let mut reader = std::io::Cursor::new(body);
        let certificates = rustls_pemfile::certs(&mut reader)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| AcmeError::new(format!("ACME PEM 证书链无效：{error}")))?;
        if certificates.is_empty() {
            return Err(AcmeError::new("ACME PEM 证书链为空"));
        }
        return Ok(certificates
            .into_iter()
            .map(|certificate| certificate.as_ref().to_vec())
            .collect());
    }
    if body.first() == Some(&0x30) {
        return Ok(vec![body.to_vec()]);
    }
    Err(AcmeError::new("ACME 证书链格式无法识别"))
}

struct Http01Server {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Http01Server {
    fn start(
        requested_port: u16,
        host: &str,
        token: &str,
        key_authorization: &str,
    ) -> Result<Self, AcmeError> {
        let listener = TcpListener::bind(("0.0.0.0", requested_port)).map_err(|error| {
            AcmeError::new(format!(
                "无法监听 ACME HTTP-01 验证端口 {requested_port}：{error}"
            ))
        })?;
        listener
            .set_nonblocking(true)
            .map_err(|error| AcmeError::new(format!("无法设置 HTTP-01 验证端口：{error}")))?;
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let expected_host = host.trim_end_matches('.').to_ascii_lowercase();
        let expected_path = format!("/.well-known/acme-challenge/{token}");
        let body = key_authorization.as_bytes().to_vec();
        let join = thread::Builder::new()
            .name("planetcapture-acme-http01".to_owned())
            .spawn(move || {
                while !worker_stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ = handle_http01(stream, &expected_host, &expected_path, &body);
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(20));
                        }
                        Err(_) => thread::sleep(Duration::from_millis(100)),
                    }
                }
            })
            .map_err(|error| AcmeError::new(format!("无法启动 HTTP-01 验证服务：{error}")))?;
        Ok(Self {
            stop,
            join: Some(join),
        })
    }
}

impl Drop for Http01Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn handle_http01(
    mut stream: TcpStream,
    expected_host: &str,
    expected_path: &str,
    body: &[u8],
) -> Result<(), String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 2048];
    while !bytes.windows(4).any(|window| window == b"\r\n\r\n") {
        if bytes.len() > 16 * 1024 {
            return Err("HTTP-01 请求头过大".to_owned());
        }
        let count = stream
            .read(&mut buffer)
            .map_err(|error| format!("HTTP-01 读取失败：{error}"))?;
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    let header = String::from_utf8_lossy(&bytes);
    let mut lines = header.split("\r\n");
    let mut request_line = lines
        .next()
        .ok_or_else(|| "HTTP-01 请求为空".to_owned())?
        .split_whitespace();
    let method = request_line.next().unwrap_or_default();
    let path = request_line.next().unwrap_or_default();
    let host_header = lines
        .find_map(|line| {
            line.split_once(':')
                .filter(|(name, _)| name.eq_ignore_ascii_case("host"))
                .map(|(_, value)| value.trim().to_ascii_lowercase())
        })
        .unwrap_or_default();
    let host_matches = host_header == expected_host
        || host_header == format!("{expected_host}:80")
        || (expected_host.parse::<IpAddr>().is_ok_and(|ip| ip.is_ipv6())
            && host_header == format!("[{expected_host}]:80"));
    if method != "GET" || !host_matches || path != expected_path {
        return write_http01_response(&mut stream, 404, b"");
    }
    write_http01_response(&mut stream, 200, body)
}

fn write_http01_response(stream: &mut TcpStream, status: u16, body: &[u8]) -> Result<(), String> {
    let reason = if status == 200 { "OK" } else { "Not Found" };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(header.as_bytes())
        .and_then(|_| stream.write_all(body))
        .map_err(|error| format!("HTTP-01 响应失败：{error}"))
}

#[cfg(windows)]
fn protect_bytes(bytes: &[u8]) -> Result<Vec<u8>, AcmeError> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: The input blob points to valid bytes for this call and the
    // output blob is released with LocalFree exactly once.
    let success = unsafe {
        CryptProtectData(
            &input,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if success == 0 || output.pbData.is_null() {
        return Err(AcmeError::new("Windows DPAPI 无法保护 ACME 私钥"));
    }
    // SAFETY: DPAPI returned a readable buffer of cbData bytes.
    let protected =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    // SAFETY: DPAPI buffers are released with LocalFree.
    unsafe {
        LocalFree(output.pbData.cast());
    }
    Ok(protected)
}

#[cfg(windows)]
fn unprotect_bytes(bytes: &[u8]) -> Result<Vec<u8>, AcmeError> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: The input blob points to protected bytes and the output blob is
    // released with LocalFree exactly once.
    let success = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if success == 0 || output.pbData.is_null() {
        return Err(AcmeError::new("Windows DPAPI 无法解密 ACME 身份"));
    }
    // SAFETY: DPAPI returned a readable buffer of cbData bytes.
    let clear =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    // SAFETY: DPAPI buffers are released with LocalFree.
    unsafe {
        LocalFree(output.pbData.cast());
    }
    Ok(clear)
}

#[cfg(not(windows))]
fn protect_bytes(_bytes: &[u8]) -> Result<Vec<u8>, AcmeError> {
    Err(AcmeError::new("ACME 私钥保护当前仅支持 Windows DPAPI"))
}

#[cfg(not(windows))]
fn unprotect_bytes(_bytes: &[u8]) -> Result<Vec<u8>, AcmeError> {
    Err(AcmeError::new("ACME 私钥保护当前仅支持 Windows DPAPI"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{BasicConstraints, CertificateSigningRequestParams, IsCa, Issuer, KeyUsagePurpose};
    use rsa::BigUint;
    use rsa::pkcs1v15::{Signature as RsaSignature, VerifyingKey};
    use rsa::signature::Verifier;
    use rustls::pki_types::CertificateSigningRequestDer;
    use std::collections::HashSet;
    use std::sync::Mutex;
    use tempfile::tempdir;

    struct MockState {
        nonce_counter: u64,
        nonces: HashSet<String>,
        bad_nonce_sent: bool,
        account_jwk: Option<Value>,
        authorization_polls: usize,
        certificate_pem: String,
        issuer: Issuer<'static, KeyPair>,
        validation_port: u16,
        host: String,
    }

    struct MockTransport {
        state: Mutex<MockState>,
    }

    impl MockTransport {
        fn new(validation_port: u16, host: &str) -> Self {
            let ca_key = KeyPair::generate().expect("CA key");
            let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA params");
            ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
            ca_params.key_usages = vec![
                KeyUsagePurpose::KeyCertSign,
                KeyUsagePurpose::DigitalSignature,
            ];
            let ca_certificate = ca_params.self_signed(&ca_key).expect("CA certificate");
            let issuer = Issuer::new(ca_params, ca_key);
            let certificate_pem = ca_certificate.pem();
            Self {
                state: Mutex::new(MockState {
                    nonce_counter: 0,
                    nonces: HashSet::new(),
                    bad_nonce_sent: false,
                    account_jwk: None,
                    authorization_polls: 0,
                    certificate_pem,
                    issuer,
                    validation_port,
                    host: host.to_owned(),
                }),
            }
        }

        fn add_nonce(state: &mut MockState) -> String {
            state.nonce_counter += 1;
            let nonce = format!("nonce-{}", state.nonce_counter);
            state.nonces.insert(nonce.clone());
            nonce
        }

        fn response(
            status: u16,
            body: Value,
            nonce: Option<String>,
            location: Option<&str>,
        ) -> HttpResponse {
            let mut headers = HashMap::new();
            if let Some(nonce) = nonce {
                headers.insert("replay-nonce".to_owned(), nonce);
            }
            if let Some(location) = location {
                headers.insert("location".to_owned(), location.to_owned());
            }
            HttpResponse {
                status,
                headers,
                body: serde_json::to_vec(&body).unwrap_or_default(),
            }
        }

        fn verify_jws(
            state: &mut MockState,
            request: &HttpRequest,
        ) -> Result<(Value, Value), AcmeError> {
            let jws: Value = serde_json::from_slice(&request.body)
                .map_err(|error| AcmeError::new(format!("mock JWS JSON: {error}")))?;
            let protected_bytes = URL_SAFE_NO_PAD
                .decode(jws["protected"].as_str().unwrap_or_default())
                .map_err(|error| AcmeError::new(format!("mock protected: {error}")))?;
            let protected: Value = serde_json::from_slice(&protected_bytes)
                .map_err(|error| AcmeError::new(format!("mock protected JSON: {error}")))?;
            if protected["alg"].as_str() != Some("RS256")
                || protected["url"].as_str() != Some(request.url.as_str())
            {
                return Err(AcmeError::new("mock JWS protected fields"));
            }
            let nonce = protected["nonce"].as_str().unwrap_or_default().to_owned();
            if !state.nonces.remove(&nonce) {
                return Err(AcmeError::new("mock JWS nonce was not fresh"));
            }
            let jwk = if let Some(jwk) = protected.get("jwk") {
                state.account_jwk = Some(jwk.clone());
                jwk.clone()
            } else {
                state
                    .account_jwk
                    .clone()
                    .ok_or_else(|| AcmeError::new("mock JWS missing account JWK"))?
            };
            let modulus = BigUint::from_bytes_be(
                &URL_SAFE_NO_PAD
                    .decode(jwk["n"].as_str().unwrap_or_default())
                    .map_err(|error| AcmeError::new(format!("mock JWK n: {error}")))?,
            );
            let exponent = BigUint::from_bytes_be(
                &URL_SAFE_NO_PAD
                    .decode(jwk["e"].as_str().unwrap_or_default())
                    .map_err(|error| AcmeError::new(format!("mock JWK e: {error}")))?,
            );
            let public = RsaPublicKey::new(modulus, exponent)
                .map_err(|error| AcmeError::new(format!("mock JWK RSA: {error}")))?;
            let signing_input = format!(
                "{}.{}",
                jws["protected"].as_str().unwrap_or_default(),
                jws["payload"].as_str().unwrap_or_default()
            );
            let signature = URL_SAFE_NO_PAD
                .decode(jws["signature"].as_str().unwrap_or_default())
                .map_err(|error| AcmeError::new(format!("mock signature: {error}")))?;
            use sha2::Sha256;
            VerifyingKey::<Sha256>::new(public)
                .verify(
                    signing_input.as_bytes(),
                    &RsaSignature::try_from(signature.as_slice())
                        .map_err(|_| AcmeError::new("mock RSA signature format"))?,
                )
                .map_err(|_| AcmeError::new("mock RSA signature verification"))?;
            let payload64 = jws["payload"].as_str().unwrap_or_default();
            let payload = if payload64.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(
                    &URL_SAFE_NO_PAD
                        .decode(payload64)
                        .map_err(|error| AcmeError::new(format!("mock payload: {error}")))?,
                )
                .map_err(|error| AcmeError::new(format!("mock payload JSON: {error}")))?
            };
            Ok((protected, payload))
        }
    }

    impl AcmeTransport for MockTransport {
        fn request(&self, request: &HttpRequest) -> Result<HttpResponse, AcmeError> {
            let mut state = self
                .state
                .lock()
                .map_err(|_| AcmeError::new("mock state poisoned"))?;
            if request.method == "GET" && request.url == "https://ca.test/directory" {
                return Ok(Self::response(
                    200,
                    json!({
                        "newNonce": "https://ca.test/nonce",
                        "newAccount": "https://ca.test/account",
                        "newOrder": "https://ca.test/order",
                        "meta": {"profiles": {"shortlived": "https://ca.test/shortlived"}}
                    }),
                    None,
                    None,
                ));
            }
            if request.method == "HEAD" && request.url == "https://ca.test/nonce" {
                let nonce = Self::add_nonce(&mut state);
                return Ok(Self::response(200, Value::Null, Some(nonce), None));
            }
            if request.method != "POST" {
                return Ok(Self::response(
                    404,
                    json!({"problem": "missing"}),
                    None,
                    None,
                ));
            }
            let (protected, payload) = Self::verify_jws(&mut state, request)?;
            if !state.bad_nonce_sent {
                state.bad_nonce_sent = true;
                return Ok(Self::response(
                    400,
                    json!({"type": "urn:ietf:params:acme:error:badNonce"}),
                    None,
                    None,
                ));
            }
            let nonce = Self::add_nonce(&mut state);
            match request.url.as_str() {
                "https://ca.test/account" => {
                    assert!(provided_kid(&protected).is_none());
                    Ok(Self::response(
                        201,
                        json!({"status": "valid"}),
                        Some(nonce),
                        Some("https://ca.test/account/1"),
                    ))
                }
                "https://ca.test/order" => {
                    assert_eq!(payload["profile"], "shortlived");
                    Ok(Self::response(
                        201,
                        json!({
                            "status": "pending",
                            "authorizations": ["https://ca.test/authz/1"],
                            "finalize": "https://ca.test/finalize/1"
                        }),
                        Some(nonce),
                        Some("https://ca.test/order/1"),
                    ))
                }
                "https://ca.test/authz/1" => {
                    state.authorization_polls += 1;
                    if state.authorization_polls == 1 {
                        Ok(Self::response(
                            200,
                            json!({
                                "status": "pending",
                                "challenges": [{
                                    "type": "http-01",
                                    "url": "https://ca.test/challenge/1",
                                    "token": "mock-token"
                                }]
                            }),
                            Some(nonce),
                            None,
                        ))
                    } else {
                        Ok(Self::response(
                            200,
                            json!({"status": "valid"}),
                            Some(nonce),
                            None,
                        ))
                    }
                }
                "https://ca.test/challenge/1" => {
                    let jwk = state
                        .account_jwk
                        .as_ref()
                        .ok_or_else(|| AcmeError::new("mock account JWK missing"))?;
                    let canonical = format!(
                        "{{\"e\":\"{}\",\"kty\":\"RSA\",\"n\":\"{}\"}}",
                        jwk["e"].as_str().unwrap_or_default(),
                        jwk["n"].as_str().unwrap_or_default()
                    );
                    let thumbprint = URL_SAFE_NO_PAD.encode(Sha256::digest(canonical.as_bytes()));
                    let expected = format!("mock-token.{thumbprint}");
                    let actual = fetch_challenge(state.validation_port, &state.host);
                    assert_eq!(actual, expected);
                    Ok(Self::response(
                        200,
                        json!({"status": "processing"}),
                        Some(nonce),
                        None,
                    ))
                }
                "https://ca.test/finalize/1" => {
                    let chain = self.sign_csr_locked(&mut state, &payload)?;
                    state.certificate_pem = chain;
                    Ok(Self::response(
                        200,
                        json!({
                            "status": "valid",
                            "certificate": "https://ca.test/certificate/1"
                        }),
                        Some(nonce),
                        None,
                    ))
                }
                "https://ca.test/certificate/1" => Ok(HttpResponse {
                    status: 200,
                    headers: HashMap::from([
                        ("replay-nonce".to_owned(), nonce),
                        (
                            "content-type".to_owned(),
                            "application/pem-certificate-chain".to_owned(),
                        ),
                    ]),
                    body: state.certificate_pem.as_bytes().to_vec(),
                }),
                _ => Ok(Self::response(
                    404,
                    json!({"problem": "unknown"}),
                    Some(nonce),
                    None,
                )),
            }
        }
    }

    impl MockTransport {
        fn sign_csr_locked(
            &self,
            state: &mut MockState,
            payload: &Value,
        ) -> Result<String, AcmeError> {
            let csr = URL_SAFE_NO_PAD
                .decode(payload["csr"].as_str().unwrap_or_default())
                .map_err(|error| AcmeError::new(format!("mock CSR base64: {error}")))?;
            let csr = CertificateSigningRequestDer::from(csr);
            let request = CertificateSigningRequestParams::from_der(&csr)
                .map_err(|error| AcmeError::new(format!("mock CSR: {error}")))?;
            let certificate = request
                .signed_by(&state.issuer)
                .map_err(|error| AcmeError::new(format!("mock sign certificate: {error}")))?;
            let mut chain = certificate.pem();
            chain.push_str(&state.certificate_pem);
            Ok(chain)
        }
    }

    fn provided_kid(protected: &Value) -> Option<&str> {
        protected.get("kid").and_then(Value::as_str)
    }

    fn fetch_challenge(port: u16, host: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("challenge connect");
        write!(
            stream,
            "GET /.well-known/acme-challenge/mock-token HTTP/1.1\r\nHost: {host}:80\r\nConnection: close\r\n\r\n"
        )
        .expect("challenge write");
        let mut response = String::new();
        stream
            .read_to_string(&mut response)
            .expect("challenge read");
        response
            .split_once("\r\n\r\n")
            .map_or(String::new(), |(_, body)| body.to_owned())
    }

    #[test]
    fn completes_signed_http01_issuance_and_loads_dpapi_identity() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let validation_port = listener.local_addr().unwrap().port();
        drop(listener);
        let host = "example.com".to_owned();
        let transport = MockTransport::new(validation_port, &host);
        let temporary = tempdir().unwrap();
        let request = AcmeIssueRequest {
            host: host.clone(),
            validation_port,
            environment: AcmeEnvironment::Staging,
            storage_root: temporary.path().to_path_buf(),
            consent: true,
            timeout: Duration::from_secs(30),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let identity =
            issue_with_transport(&request, &transport, "https://ca.test/directory", true)
                .expect("ACME issue");
        assert_eq!(identity.host, host);
        assert!(!identity.certificate_chain_der.is_empty());
        let loaded = load_identity(temporary.path(), AcmeEnvironment::Staging, &host)
            .expect("load identity")
            .expect("identity exists");
        assert_eq!(loaded.certificate_chain_der, identity.certificate_chain_der);
        assert_eq!(loaded.private_key_der, identity.private_key_der);
        let account_path = account_key_path(temporary.path(), AcmeEnvironment::Staging);
        let account_before = fs::read(&account_path).unwrap();
        issue_with_transport(&request, &transport, "https://ca.test/directory", true)
            .expect("renewal");
        assert_eq!(fs::read(account_path).unwrap(), account_before);
    }

    #[test]
    fn rejects_missing_consent_and_invalid_hosts() {
        let temporary = tempdir().unwrap();
        let mut request = AcmeIssueRequest {
            host: "example.com".to_owned(),
            validation_port: 8768,
            environment: AcmeEnvironment::Production,
            storage_root: temporary.path().to_path_buf(),
            consent: false,
            timeout: Duration::from_secs(30),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        assert!(validate_request(&request).is_err());
        request.consent = true;
        request.host = "localhost".to_owned();
        assert!(validate_request(&request).is_err());
        request.host = "192.0.2.10".to_owned();
        validate_request(&request).unwrap();
    }

    #[test]
    fn renewal_threshold_uses_short_lived_window() {
        let now = Utc::now();
        let mut identity = AcmeIdentity {
            host: "example.com".to_owned(),
            environment: AcmeEnvironment::Production,
            certificate_chain_der: vec![vec![1]],
            private_key_der: vec![2],
            issued_at: now,
            expires_at: now + ChronoDuration::days(7),
            short_lived: true,
        };
        assert!(!identity.needs_renewal(now));
        assert!(identity.needs_renewal(now + ChronoDuration::days(5)));
        identity.short_lived = false;
        identity.expires_at = now + ChronoDuration::days(60);
        assert!(!identity.needs_renewal(now));
        assert!(identity.needs_renewal(now + ChronoDuration::days(31)));
    }

    #[test]
    fn honors_ca_retry_after_cooldown() {
        let temporary = tempdir().unwrap();
        let request = AcmeIssueRequest {
            host: "example.com".to_owned(),
            validation_port: 8768,
            environment: AcmeEnvironment::Production,
            storage_root: temporary.path().to_path_buf(),
            consent: true,
            timeout: Duration::from_secs(30),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        record_failure_cooldown(&request, &AcmeError::retry_after("rate limited", 7200)).unwrap();
        let remaining = cooldown_remaining(&request).unwrap().unwrap();
        assert!((7195..=7200).contains(&remaining));
        clear_cooldown(&request).unwrap();
        assert!(cooldown_remaining(&request).unwrap().is_none());
    }
}
