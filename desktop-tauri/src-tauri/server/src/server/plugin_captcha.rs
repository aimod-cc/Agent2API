use axum::extract::Path;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};

struct FrameSpec {
    csp: &'static str,
    html: &'static str,
}

fn frame_spec(engine: &str) -> Option<FrameSpec> {
    match engine {
        "tcaptcha" => Some(FrameSpec {
            csp: "default-src 'none'; script-src 'unsafe-inline' https://turing.captcha.qcloud.com https://ca.turing.captcha.qcloud.com https://*.captcha.qcloud.com https://*.gtimg.com; frame-src https://*.captcha.qcloud.com https://*.captcha.gtimg.com https://*.gtimg.com; connect-src https://*.captcha.qcloud.com https://*.qcloud.com https://*.gtimg.com; img-src data: blob: https://*.captcha.qcloud.com https://*.qcloud.com https://*.gtimg.com; style-src 'unsafe-inline' https://*.captcha.qcloud.com https://*.gtimg.com; font-src data: https://*.gtimg.com https://*.captcha.qcloud.com; base-uri 'none'; form-action 'none'; object-src 'none'",
            html: include_str!("plugin_captcha/tcaptcha.html"),
        }),
        "yidun" => Some(FrameSpec {
            csp: "default-src 'none'; script-src 'unsafe-inline' https://cstaticdun.126.net https://*.dun.163.com https://*.126.net; frame-src https://*.dun.163.com https://*.126.net; connect-src https://*.dun.163.com https://*.126.net; img-src data: blob: https://*.dun.163.com https://*.126.net https://*.nosdn.127.net https://*.nos-jd.163yun.com; style-src 'unsafe-inline' https://*.dun.163.com https://*.126.net; font-src data: https://*.126.net https://*.dun.163.com; base-uri 'none'; form-action 'none'; object-src 'none'",
            html: include_str!("plugin_captcha/yidun.html"),
        }),
        "dingxiang" => Some(FrameSpec {
            csp: "default-src 'none'; script-src 'unsafe-inline' https://cdn.dingxiang-inc.com https://*.dingxiang-inc.com; frame-src https://*.dingxiang-inc.com; connect-src https://*.dingxiang-inc.com; img-src data: blob: https://*.dingxiang-inc.com; style-src 'unsafe-inline' https://*.dingxiang-inc.com; font-src data: https://*.dingxiang-inc.com; base-uri 'none'; form-action 'none'; object-src 'none'",
            html: include_str!("plugin_captcha/dingxiang.html"),
        }),
        "turnstile" => Some(FrameSpec {
            csp: "default-src 'none'; script-src 'unsafe-inline' https://challenges.cloudflare.com; frame-src https://challenges.cloudflare.com; connect-src https://challenges.cloudflare.com; img-src data: https://challenges.cloudflare.com; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; object-src 'none'",
            html: include_str!("plugin_captcha/turnstile.html"),
        }),
        "recaptcha" => Some(FrameSpec {
            csp: "default-src 'none'; script-src 'unsafe-inline' https://www.recaptcha.net https://www.google.com https://www.gstatic.com; frame-src https://www.recaptcha.net https://www.google.com; connect-src https://www.recaptcha.net https://www.google.com https://www.gstatic.com; img-src data: https://www.recaptcha.net https://www.google.com https://www.gstatic.com; style-src 'unsafe-inline' https://www.recaptcha.net https://www.google.com https://www.gstatic.com; base-uri 'none'; form-action 'none'; object-src 'none'",
            html: include_str!("plugin_captcha/recaptcha.html"),
        }),
        "hcaptcha" => Some(FrameSpec {
            csp: "default-src 'none'; script-src 'unsafe-inline' https://js.hcaptcha.com https://*.hcaptcha.com; frame-src https://hcaptcha.com https://*.hcaptcha.com; connect-src https://*.hcaptcha.com; img-src data: https://*.hcaptcha.com; style-src 'unsafe-inline' https://hcaptcha.com https://*.hcaptcha.com; base-uri 'none'; form-action 'none'; object-src 'none'",
            html: include_str!("plugin_captcha/hcaptcha.html"),
        }),
        _ => None,
    }
}

pub(crate) async fn frame(Path(engine): Path<String>) -> Response {
    let Some(spec) = frame_spec(&engine) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, spec.csp),
        ],
        spec.html,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_specs_cover_all_hosted_engines_without_self_connect() {
        for engine in ["tcaptcha", "yidun", "dingxiang", "turnstile", "recaptcha", "hcaptcha"] {
            let spec = frame_spec(engine).expect("engine frame should exist");
            assert!(spec.csp.contains("default-src 'none'"));
            assert!(spec.csp.contains("base-uri 'none'"));
            assert!(spec.csp.contains("form-action 'none'"));
            assert!(spec.csp.contains("object-src 'none'"));
            assert!(!spec.csp.contains("'self'"), "{engine} CSP must not grant 'self'");
            assert!(spec.html.contains("agent2api-plugin-captcha-connect"));
        }
        assert!(frame_spec("unknown").is_none());
        assert!(frame_spec("../etc/passwd").is_none());
    }
}
