//! wecom-cli（bin 层）统一错误类型。
//!
//! 三层嵌套错误模型，每层只定义本层特有的错误变体，下层错误经委托变体逐层透传：
//!
//! ```text
//! wecom_cli::Error::Wecom(wecom::Error::Wrapped(wecom_transport::Error::Xxx))
//! ```
//!
//! 错误码段（总段 893000–893999）：
//! - wecom：893000–893099；wecom-transport：893100–893199；wecom-cli（本层）：893200–893299；
//! - 893999：三层共享兜底码（仅意料之外的分支 / 系统失败；逻辑错误必须有专属变体与错误码）。
//!
//! 跨边界转换：
//! - bin → wecom（扩展命令出口）/ bin → transport（[`WecomBackend`] 出口）：
//!   `Wecom` 委托变体拆包（不套娃），本层变体装箱为下层的 `Other`
//!   （Display 已携带完整文案与错误码，回程不做 downcast 还原）；
//!   [`Error::Context`] 例外——它是纯委托包装，跨 transport 出口时装箱保真，
//!   以免丢掉原因类别。
//!
//! [`WecomBackend`]: crate::transport::backend::WecomBackend

use serde_json::{Value, json};
use wecom_error::WecomError as _;

// Error code range: 893000 - 893999, this crate uses 893200 - 893299.

/// Authorization error code (missing credentials/token, or no bot credentials
/// for silent token refresh).
pub const E_AUTH: i64 = 893201;
/// QR-code scan timeout error code.
pub const E_QR_TIMEOUT: i64 = 893202;
/// Credential crypto error code (encrypt/decrypt/key failures).
pub const E_CRYPTO: i64 = 893203;
/// Catch-all error code (unexpected branches / system failures only).
pub const E_OTHER: i64 = 893999;

/// wecom-cli（bin 层）统一错误。
///
/// - [`Error::Wecom`]：wecom 库层错误（含其透传的 transport 错误），访问器委托内层。
/// - 后台响应协议异常（缺字段/格式不符）不单独设变体，统一经
///   [`Error::protocol`] 构造为 transport 层 [`wecom_transport::Error::Parse`]。
/// - [`Error::Context`]：原因已经准确、只需补充上下文的场景；类别与错误码仍归原因所有。
/// - [`Error::Other`] 仅用于意料之外的分支 / 系统失败；逻辑错误必须有自己的变体。
#[derive(Debug)]
pub enum Error {
    /// wecom 库层错误（含其透传的 transport 错误）。
    Wecom(wecom::Error),

    /// 鉴权错误：需要授权但无可用凭据/token，或缺 bot 凭据无法静默刷新。
    Auth(String),

    /// 扫码超时（5 分钟），请重试。
    QrTimeout,

    /// 凭据加密/解密/密钥相关失败。
    Crypto(String),

    /// 追加上下文的包装：`code` / `error_type` / `exit_code` 与 JSON 形状全部委托
    /// `cause`，只把可读 `message` 换成补充上下文后的文案。
    ///
    /// 用于「原因本身已经准确，只是需要说明它为何发生」的场景（如 853004 静默
    /// 刷新失败、新 token 落盘失败）：对外仍是原因原生类别，不新增错误类型与错误码。
    Context {
        /// 补充上下文后的完整可读文案。
        message: String,
        /// 原始失败原因（类别与错误码的归属者）。
        cause: Box<Error>,
    },

    /// 兜底：仅意料之外的分支 / 系统失败使用；逻辑错误必须有自己的变体。
    Other(Box<dyn std::error::Error + Send + Sync>),
}

impl Error {
    /// 后台响应协议异常（缺字段/格式不符）→ transport 层
    /// [`wecom_transport::Error::Parse`]（code = E_PARSE 893103）。
    pub fn protocol(
        message: impl Into<String>,
        endpoint: impl Into<String>,
        body: serde_json::Value,
    ) -> Self {
        wecom_transport::Error::Parse {
            message: message.into(),
            endpoint: endpoint.into(),
            body: Box::new(body),
            source: None,
        }
        .into()
    }

    /// Category error code for this variant.
    ///
    /// [`Error::Wecom`] delegates to [`wecom::Error::code`]（一路透传至
    /// transport 层或后台错误码）；本层变体返回各自的 8932xx 码；
    /// [`Error::Context`] 沿用 `cause` 的错误码；[`Error::Other`] 返回共享兜底码 893999。
    #[must_use]
    pub fn code(&self) -> i64 {
        match self {
            Error::Wecom(inner) => inner.code(),
            Error::Auth(_) => E_AUTH,
            Error::QrTimeout => E_QR_TIMEOUT,
            Error::Crypto(_) => E_CRYPTO,
            Error::Context { cause, .. } => cause.code(),
            Error::Other(_) => E_OTHER,
        }
    }

    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Error::Wecom(inner) => inner.message(),
            Error::Auth(message) | Error::Crypto(message) => message.clone(),
            Error::QrTimeout => "扫码超时（5 分钟），请重试".to_string(),
            Error::Context { message, .. } => message.clone(),
            Error::Other(e) => e.to_string(),
        }
    }

    /// Convert this error into a structured JSON [`Value`].
    ///
    /// [`Error::Wecom`] delegates to [`wecom::Error::to_json`]；[`Error::Context`]
    /// 沿用 `cause` 的形状只替换 `error.message`；本层其余变体输出
    /// `{"error": {"type", "code", "message"}}` 结构。
    #[must_use]
    pub fn to_json(&self) -> Value {
        let ty = match self {
            Error::Wecom(inner) => return inner.to_json(),
            Error::Context { message, cause } => return context_json(cause, message),
            Error::Auth(_) => "AuthError",
            Error::QrTimeout => "QrTimeout",
            Error::Crypto(_) => "CryptoError",
            Error::Other(_) => "UnknownError",
        };
        json!({
            "error": {
                "type": ty,
                "code": self.code(),
                "message": self.message(),
            },
        })
    }

    /// Render the error as a ready-to-display string.
    ///
    /// [`Error::Wecom`] delegates to [`wecom::Error::render`]；本层变体输出
    /// pretty-printed JSON。
    #[must_use]
    pub fn render(&self) -> String {
        if let Error::Wecom(inner) = self {
            return inner.render();
        }
        serde_json::to_string_pretty(&self.to_json()).unwrap_or_else(|_| self.to_string())
    }

    /// Suggested process exit code.
    ///
    /// [`Error::Wecom`] delegates to [`wecom::Error::exit_code`]（如 `CliOutput`
    /// 的 0/2）；[`Error::Context`] 沿用 `cause` 的建议值；本层其余变体统一为 1。
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        match self {
            Error::Wecom(inner) => inner.exit_code(),
            Error::Context { cause, .. } => cause.exit_code(),
            _ => 1,
        }
    }
}

/// [`Error::Context`] 的 JSON：沿用 `cause` 的形状（保留 `kind` / `endpoint` 等
/// 上下文字段），只把 `error.message` 换成补充上下文后的文案；`cause` 不产出
/// `error` 对象时（如 transport `Api` 的原始 body 透传）原样返回其 JSON。
fn context_json(cause: &Error, message: &str) -> Value {
    let mut value = cause.to_json();
    if let Some(error) = value.get_mut("error").and_then(Value::as_object_mut) {
        error.insert("message".into(), Value::String(message.to_owned()));
    }
    value
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let code = self.code();
        match self {
            Error::Wecom(inner) => write!(f, "{inner}"),
            Error::Auth(msg) => write!(f, "AuthError: {msg} [code={code}]"),
            Error::QrTimeout => write!(f, "QrTimeout: {} [code={code}]", self.message()),
            Error::Crypto(msg) => write!(f, "CryptoError: {msg} [code={code}]"),
            Error::Context { message, cause } => {
                write!(
                    f,
                    "{}: {message} [code={code}] ({cause})",
                    cause.error_type()
                )
            }
            Error::Other(e) => write!(f, "UnknownError: {e} [code={code}]"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Wecom(inner) => Some(inner),
            Error::Context { cause, .. } => Some(cause.as_ref()),
            Error::Other(inner) => Some(inner.as_ref()),
            _ => None,
        }
    }
}

impl wecom_error::WecomError for Error {
    fn code(&self) -> i64 {
        Error::code(self)
    }

    fn message(&self) -> String {
        Error::message(self)
    }

    fn error_type(&self) -> &'static str {
        match self {
            Error::Wecom(inner) => inner.error_type(),
            Error::Auth(_) => "AuthError",
            Error::QrTimeout => "QrTimeout",
            Error::Crypto(_) => "CryptoError",
            Error::Context { cause, .. } => cause.error_type(),
            Error::Other(_) => "UnknownError",
        }
    }

    fn to_json(&self) -> Value {
        Error::to_json(self)
    }

    fn render(&self) -> String {
        Error::render(self)
    }

    fn exit_code(&self) -> i32 {
        Error::exit_code(self)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

// ── 下层 → 本层 ────────────────────────────────────────────────

impl From<wecom::Error> for Error {
    /// 统一裹进 [`Error::Wecom`]，不做特判。
    fn from(e: wecom::Error) -> Self {
        Error::Wecom(e)
    }
}

impl From<wecom_transport::Error> for Error {
    fn from(e: wecom_transport::Error) -> Self {
        Error::Wecom(e.into())
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Wecom(e.into())
    }
}

impl From<wecom_fs::Error> for Error {
    fn from(e: wecom_fs::Error) -> Self {
        Error::Wecom(e.into())
    }
}

impl From<clap::Error> for Error {
    fn from(e: clap::Error) -> Self {
        // 扩展命令二次解析失败视为用法错误，复用 wecom 层 CliOutput（exit code 2）。
        Error::Wecom(wecom::Error::CliOutput {
            code: 2,
            message: e.to_string(),
            source: Some(e),
        })
    }
}

// ── 本层 → 下层（跨边界出口）────────────────────────────────────

impl From<Error> for wecom::Error {
    fn from(e: Error) -> Self {
        match e {
            // 已委托下层的错误直接拆包，避免装箱套娃。
            Error::Wecom(inner) => inner,
            other => wecom::Error::other(Box::new(other)),
        }
    }
}

impl From<Error> for wecom_transport::Error {
    fn from(e: Error) -> Self {
        match e {
            // Transport 委托错误直接拆包：保留 Api 等变体的 errcode 语义
            // （否则装箱后上层无法再匹配后台错误码）。`Wrapped` 负载经
            // downcast 还原具体 transport 错误；无法还原的负载沿链透传，
            // 其 `code` / `error_type` / `to_json` 能力不丢失。
            Error::Wecom(wecom::Error::Wrapped(payload)) => {
                wecom_error::downcast_or(payload, wecom_transport::Error::Wrapped)
            }
            // `Context` 是纯委托包装，装箱保真（否则降级为 OtherError 会丢掉原因类别）。
            context @ Error::Context { .. } => wecom_transport::Error::Wrapped(Box::new(context)),
            other => wecom_transport::Error::other(Box::new(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    //! ## 模块摘要：Error（wecom-cli bin 层统一错误类型）
    //!
    //! ### 关键接口
    //! - [Error::code] / [Error::message] / [Error::to_json] / [Error::render] /
    //!   [Error::exit_code] — Wecom 变体委托内层，本层变体按各自 8932xx 码产出
    //! - `WecomError for Error` — 能力委托上述 inherent 实现，供包装器透传类别
    //! - [Error::protocol] — 构造 transport 层 Parse 变体的协议异常
    //! - `From` 双向转换 — 下层统一包裹为 Wecom；出口方向 Wecom 委托变体拆包
    //!
    //! ### 关键分支与异常路径
    //! - 本层 `Error` 为 Auth / QrTimeout / Crypto / Context / Other 五个变体；`Context` 承载「保留原因类别、仅补充上下文」；协议异常复用 transport Parse
    //! - 本层变体跨边界装箱为下层 Other（Display 携带完整文案与错误码，不做还原）

    use assert_json_diff::assert_json_eq;
    use wecom_error::WecomError;

    use super::*;

    // ── code() / message() ──

    /// P0：[Error::code] 本层各变体映射到专属 8932xx 码
    /// 条件：分别构造 Auth / QrTimeout / Crypto / Other
    /// 断言：code() 返回对应常量
    #[test]
    fn code_maps_each_variant() {
        assert_eq!(Error::Auth("x".into()).code(), E_AUTH);
        assert_eq!(Error::QrTimeout.code(), E_QR_TIMEOUT);
        assert_eq!(Error::Crypto("x".into()).code(), E_CRYPTO);
        assert_eq!(Error::Other("x".into()).code(), E_OTHER);
    }

    /// P0：[Error::code] Wecom 变体委托内层 code
    /// 条件：构造 Wecom(wecom::Error::validation)
    /// 断言：code() == 893001（wecom 层 E_VALIDATION）
    #[test]
    fn code_wecom_delegates() {
        let e = Error::Wecom(wecom::Error::validation("x"));
        assert_eq!(e.code(), 893001);
    }

    /// P0：[Error::message] QrTimeout 返回固定指引文案
    /// 条件：构造 QrTimeout
    /// 断言：message 含「扫码超时」
    #[test]
    fn message_qr_timeout() {
        assert!(Error::QrTimeout.message().contains("扫码超时"));
    }

    // ── to_json() / render() ──

    /// P0：[Error::to_json] 本层变体输出 type/code/message 结构
    /// 条件：构造 Auth("need login")
    /// 断言：JSON 为 {"error":{"type":"AuthError","code":893201,"message":"need login"}}
    #[test]
    fn to_json_auth() {
        let e = Error::Auth("need login".into());
        assert_json_eq!(
            e.to_json(),
            json!({
                "error": {
                    "type": "AuthError",
                    "code": E_AUTH,
                    "message": "need login",
                }
            })
        );
    }

    /// P0：[Error::Context] 落盘 IO 失败保留 IO 分类并追加认证上下文
    /// 条件：cause 为 wecom::Error::io
    /// 断言：code 893003、type IOError、message 为上下文、to_json 保留 kind、source 指向 cause
    #[test]
    fn context_preserves_io_category() {
        let cause = Error::Wecom(wecom::Error::io(
            "Failed to publish file",
            std::io::Error::other("disk full"),
        ));
        let message = "本地授权凭证已过期，自动刷新失败：Failed to publish file: disk full";
        let e = Error::Context {
            message: message.into(),
            cause: Box::new(cause),
        };

        assert_eq!(e.code(), wecom_error::codes::E_IO);
        assert_eq!(e.error_type(), "IOError");
        assert_eq!(e.message(), message);
        let json = e.to_json();
        assert_eq!(json["error"]["type"], json!("IOError"));
        assert_eq!(json["error"]["code"], json!(wecom_error::codes::E_IO));
        assert_eq!(json["error"]["message"], json!(message));
        assert!(json["error"]["kind"].is_string(), "json: {json}");
        let source = std::error::Error::source(&e).expect("source");
        assert!(source.to_string().contains("Failed to publish file"));
    }

    /// P1：[Error::Context] cause 为 transport Api（原始 body 透传、无 error 对象）时原样返回其 JSON
    /// 条件：cause 为 Wecom(Transport(Api{40001}))
    /// 断言：code 透传后台码、type ApiError、to_json 为原始 body（不合成 error 包装）
    #[test]
    fn context_passes_through_when_cause_has_no_error_object() {
        let cause = Error::Wecom(wecom::Error::Wrapped(Box::new(
            wecom_transport::Error::Api {
                message: "invalid bot secret".into(),
                action: "/get_cli_config".into(),
                code: Some(40001),
                body: Box::new(json!({"errcode": 40001, "errmsg": "invalid bot secret"})),
            },
        )));
        let e = Error::Context {
            message: "context".into(),
            cause: Box::new(cause),
        };

        assert_eq!(e.code(), 40001);
        assert_eq!(e.error_type(), "ApiError");
        assert_json_eq!(
            e.to_json(),
            json!({"errcode": 40001, "errmsg": "invalid bot secret"})
        );
    }

    /// P1：[Error::to_json] 各变体的 JSON type 命名
    /// 条件：分别构造各变体
    /// 断言：type 字段符合约定命名
    #[test]
    fn to_json_type_names() {
        let cases: Vec<(Error, &str)> = vec![
            (Error::Auth("x".into()), "AuthError"),
            (Error::QrTimeout, "QrTimeout"),
            (Error::Crypto("x".into()), "CryptoError"),
            (Error::Other("x".into()), "UnknownError"),
        ];
        for (e, ty) in cases {
            assert_eq!(e.to_json()["error"]["type"], json!(ty), "type for {e:?}");
        }
    }

    /// P0：[Error] 实现 WecomError 能力：error_type 与本层 JSON type 一致
    /// 条件：四个本层变体与一个 Wecom 变体
    /// 断言：error_type() 返回对应标签，Wecom 委托内层
    #[test]
    fn error_wecom_error_reports_type() {
        let cases: Vec<(Error, &str)> = vec![
            (Error::Auth("x".into()), "AuthError"),
            (Error::QrTimeout, "QrTimeout"),
            (Error::Crypto("x".into()), "CryptoError"),
            (Error::Other("x".into()), "UnknownError"),
        ];
        for (e, ty) in cases {
            assert_eq!(e.error_type(), ty, "type for {e:?}");
            assert_eq!(e.to_json()["error"]["type"], json!(ty));
        }

        let e = Error::Wecom(wecom::Error::validation("x"));
        assert_eq!(e.error_type(), "ValidationError");
    }

    /// P1：[Error] WecomError 其余能力委托 inherent 实现，不递归
    /// 条件：构造 Crypto("bad key")
    /// 断言：trait 与 inherent 的 code/message/to_json/render/exit_code 一致
    #[test]
    fn error_wecom_error_delegates_to_inherent() {
        let e = Error::Crypto("bad key".into());
        assert_eq!(WecomError::code(&e), e.code());
        assert_eq!(WecomError::message(&e), e.message());
        assert_eq!(WecomError::to_json(&e), e.to_json());
        assert_eq!(WecomError::render(&e), e.render());
        assert_eq!(WecomError::exit_code(&e), e.exit_code());
    }

    /// P0：[Error::render] Wecom 变体委托内层 render
    /// 条件：构造 Wecom(wecom::Error::validation("field required"))
    /// 断言：render 输出与内层 render 一致（含 ValidationError）
    #[test]
    fn render_wecom_delegates() {
        let inner = wecom::Error::validation("field required");
        let expected = inner.render();
        let e = Error::Wecom(inner);
        assert_eq!(e.render(), expected);
    }

    /// P1：[Error::render] 本层变体输出可解析 JSON
    /// 条件：构造 Crypto("bad key")
    /// 断言：render 反序列化后 type/code/message 正确
    #[test]
    fn render_crypto() {
        let e = Error::Crypto("bad key".into());
        let v: Value = serde_json::from_str(&e.render()).unwrap();
        assert_json_eq!(
            v,
            json!({
                "error": {
                    "type": "CryptoError",
                    "code": E_CRYPTO,
                    "message": "bad key",
                }
            })
        );
    }

    // ── exit_code() ──

    /// P0：[Error::exit_code] Wecom 委托内层；本层变体为 1
    /// 条件：Wecom(CliOutput code=2) 与 QrTimeout
    /// 断言：exit_code 分别为 2 与 1
    #[test]
    fn exit_code_delegates_wecom() {
        let e = Error::Wecom(wecom::Error::CliOutput {
            code: 2,
            message: "usage".into(),
            source: None,
        });
        assert_eq!(e.exit_code(), 2);
        assert_eq!(Error::QrTimeout.exit_code(), 1);
    }

    // ── Display ──

    /// P0：[Error::Display] 本层变体含类型名、消息与错误码
    /// 条件：构造 Crypto("bad ciphertext")
    /// 断言：Display 含 "CryptoError"、"bad ciphertext"、code=893203
    #[test]
    fn display_crypto() {
        let e = Error::Crypto("bad ciphertext".into());
        let s = format!("{e}");
        assert!(s.contains("CryptoError"));
        assert!(s.contains("bad ciphertext"));
        assert!(s.contains("code=893203"));
    }

    /// P1：[Error::Display] Wecom 变体委托内层 Display
    /// 条件：构造 Wecom(wecom::Error::config("bad cfg"))
    /// 断言：Display 含 "ConfigError" 与 "bad cfg"
    #[test]
    fn display_wecom_delegates() {
        let e = Error::Wecom(wecom::Error::config("bad cfg"));
        let s = format!("{e}");
        assert!(s.contains("ConfigError"));
        assert!(s.contains("bad cfg"));
    }

    // ── protocol() ──

    /// P0：[Error::protocol] 构造为三层嵌套的 transport Parse 变体
    /// 条件：Error::protocol("missing token", "/auth", Value::Null)
    /// 断言：匹配 Wecom(Transport(Parse))，code == E_PARSE(893103)
    #[test]
    fn protocol_constructs_transport_parse() {
        let e = Error::protocol("missing token", "/auth", Value::Null);
        assert!(matches!(e, Error::Wecom(wecom::Error::Wrapped(_))));
        assert_eq!(e.code(), 893103);
        assert_eq!(e.message(), "missing token");
    }

    // ── From：下层 → 本层 ──

    /// P0：[From<wecom::Error>] 统一包裹为 Wecom，不做特判
    /// 条件：wecom::Error::other("plain")
    /// 断言：直接匹配 Wecom(Other)，code 为共享兜底 893999
    #[test]
    fn from_wecom_wraps_uniformly() {
        let e = Error::from(wecom::Error::other("plain".into()));
        assert!(matches!(e, Error::Wecom(wecom::Error::Wrapped(_))));
        assert_eq!(e.code(), E_OTHER);
    }

    /// P1：[From<wecom_transport::Error>] 转换为 Wecom(Transport) 嵌套
    /// 条件：wecom_transport::Error::Http
    /// 断言：三层嵌套 Wecom(Transport(Http))，code 委托 E_HTTP(893102)
    #[test]
    fn from_transport_error_nests() {
        let e = Error::from(wecom_transport::Error::Http {
            message: "not found".into(),
            endpoint: "/x".into(),
            status: 404,
        });
        assert!(matches!(e, Error::Wecom(wecom::Error::Wrapped(_))));
        assert_eq!(e.code(), 893102);
    }

    /// P1：[From<std::io::Error>] 转换为 Wecom(Io)
    /// 条件：io::Error NotFound
    /// 断言：匹配 Wecom(Io)，code 为 wecom 层 E_IO(893003)
    #[test]
    fn from_io_error_nests_wecom_io() {
        let e = Error::from(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no such file",
        ));
        assert!(e.code() == wecom::E_IO);
        assert_eq!(e.code(), 893003);
    }

    /// P1：[From<clap::Error>] 转换为 Wecom(CliOutput)，exit code 2
    /// 条件：clap::Error::raw(InvalidValue)
    /// 断言：匹配 Wecom(CliOutput)，exit_code() == 2
    #[test]
    fn from_clap_error_becomes_cli_output() {
        let e = Error::from(clap::Error::raw(
            clap::error::ErrorKind::InvalidValue,
            "bad value",
        ));
        assert!(matches!(e, Error::Wecom(wecom::Error::CliOutput { .. })));
        assert_eq!(e.exit_code(), 2);
    }

    // ── From：本层 → 下层（跨边界出口）──

    /// P0：[From<Error> for wecom::Error] Wecom 变体拆包不套娃
    /// 条件：Error::Wecom(Validation)
    /// 断言：拆包不套娃（得到携带原能力集的 Wrapped，而非二次装箱）
    #[test]
    fn into_wecom_unwraps_wecom_variant() {
        let e: wecom::Error = Error::Wecom(wecom::Error::validation("x")).into();
        assert!(matches!(e, wecom::Error::Wrapped(_)));
    }

    /// P0：[From<Error> for wecom::Error] 本层变体装箱为 Other
    /// 条件：Error::Auth → wecom::Error
    /// 断言：装箱为 Other，且可 downcast 回 bin 层错误
    #[test]
    fn into_wecom_boxes_cli_variant() {
        let e: wecom::Error = Error::Auth("need login".into()).into();
        match e {
            wecom::Error::Wrapped(w) => {
                let inner = w
                    .as_any()
                    .downcast_ref::<wecom_error::OtherError>()
                    .and_then(|o| o.0.downcast_ref::<Error>());
                assert!(inner.is_some_and(|e| { matches!(e, Error::Auth(_)) }));
            }
            other => panic!("expected Other, got {other:?}"),
        }
    }

    /// P0：[From<Error> for wecom_transport::Error] Wecom(Transport) 拆包保留 Api 语义
    /// 条件：Error::Wecom(Transport(Api{code:853004}))
    /// 断言：直接得到 transport Api 变体，errcode 可匹配
    #[test]
    fn into_transport_unwraps_transport_variant() {
        let e: wecom_transport::Error = Error::Wecom(wecom::Error::Wrapped(Box::new(
            wecom_transport::Error::Api {
                message: "expired".into(),
                action: "/x".into(),
                code: Some(853004),
                body: Box::new(Value::Null),
            },
        )))
        .into();
        assert!(matches!(
            e,
            wecom_transport::Error::Api {
                code: Some(853004),
                ..
            }
        ));
    }

    /// P1：[From<Error> for wecom_transport::Error] 本层变体装箱为 OtherError
    /// 条件：Error::Crypto → wecom_transport::Error
    /// 断言：Wrapped 负载中可 downcast 回 bin 层错误
    #[test]
    fn into_transport_boxes_cli_variant() {
        let e: wecom_transport::Error = Error::Crypto("x".into()).into();
        match e {
            wecom_transport::Error::Wrapped(w) => {
                let inner = w
                    .as_any()
                    .downcast_ref::<wecom_error::OtherError>()
                    .and_then(|o| o.0.downcast_ref::<Error>());
                assert!(inner.is_some_and(|e| { matches!(e, Error::Crypto(_)) }));
            }
            other => panic!("expected Wrapped, got {other:?}"),
        }
    }

    // ── 跨边界装箱行为 ──

    /// P1：本层变体经扩展命令出口装箱后，文案经 Display 保留（不做还原）
    /// 条件：Error::Auth → wecom::Error（Other 装箱）→ Error（Wecom 包裹）
    /// 断言：code 为共享兜底 893999，message 为内层 Display（含原始错误码文本）
    #[test]
    fn boxed_cli_error_keeps_display_message() {
        let wecom_err: wecom::Error = Error::Auth("need login".into()).into();
        let back = Error::from(wecom_err);
        assert!(matches!(back, Error::Wecom(wecom::Error::Wrapped(_))));
        assert_eq!(back.code(), E_OTHER);
        let msg = back.message();
        assert!(msg.contains("AuthError"));
        assert!(msg.contains("need login"));
    }

    /// P1：[Error::code] Wecom 委托透传后台错误码
    /// 条件：Wecom(Transport(Api{code:40001}))
    /// 断言：code() 透传后台错误码 40001，to_json 为原始 body
    #[test]
    fn wecom_transport_api_code_delegates() {
        let body = json!({"errcode": 40001, "errmsg": "invalid credential"});
        let e = Error::Wecom(wecom::Error::Wrapped(Box::new(
            wecom_transport::Error::Api {
                message: "invalid credential".into(),
                action: "/x".into(),
                code: Some(40001),
                body: Box::new(body.clone()),
            },
        )));
        assert_eq!(e.code(), 40001);
        assert_eq!(e.to_json(), body);
    }

    /// P1：[std::error::Error::source] Wecom / Other 暴露内层 source
    /// 条件：构造 Wecom(Validation) 与 Other(io)
    /// 断言：source() 均非 None；QrTimeout 为 None
    #[test]
    fn source_chain() {
        use std::error::Error as _;
        let e = Error::Wecom(wecom::Error::validation("x"));
        assert!(e.source().is_some());
        let e = Error::Other(std::io::Error::other("io").into());
        assert!(e.source().is_some());
        assert!(Error::QrTimeout.source().is_none());
    }
}
