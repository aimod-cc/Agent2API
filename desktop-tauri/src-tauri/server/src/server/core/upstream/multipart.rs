//! multipart/form-data 出站表单构造：只承载内联文件，此层不读本地路径、不拉取外部 URL。
//!
//! 同时服务两类调用方：
//!   - 插件与图片编辑（14 MiB 内联上限由调用方各自先校验），使用 `fields`（键值对象）+ `files`；
//!   - 自定义提供商语音转写（`/v1/audio/transcriptions`，OpenAI 规范单文件上限 25 MiB，总上限 28 MiB），
//!     额外支持 `field_entries`（有序 `[name, value]` 二元组数组）以保序透传重复同名字段
//!     （如 `timestamp_granularities[]`、`languages[]`、`keywords[]`）。

use base64::Engine;
use serde::Deserialize;
use serde_json::Value;

/// 出站 multipart 总字节上限（28 MiB：覆盖 OpenAI 语音转写 25 MiB 音频文件 + 表单字段）。
const MAX_BYTES: usize = 28 * 1024 * 1024;
const MAX_FIELDS: usize = 64;

#[derive(Deserialize)]
struct File {
    field: String,
    filename: String,
    content_type: String,
    base64: String,
}

fn safe_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-[]".contains(&byte))
}

fn scalar_text(value: &Value) -> Result<Option<String>, String> {
    match value {
        Value::Null => Ok(None),
        Value::String(text) => Ok(Some(text.clone())),
        Value::Number(_) | Value::Bool(_) => Ok(Some(value.to_string())),
        _ => Err("上传表单字段必须是标量值".to_string()),
    }
}

pub(super) fn request_form(payload: &str) -> Result<reqwest::multipart::Form, String> {
    let body: Value =
        serde_json::from_str(payload).map_err(|_| "上传信封不是合法 JSON".to_string())?;
    let multipart = body
        .get("multipart")
        .filter(|value| value.is_object())
        .ok_or_else(|| "上传计划缺少 multipart 信封".to_string())?;
    let fields = multipart
        .get("fields")
        .and_then(Value::as_object)
        .filter(|fields| fields.len() <= MAX_FIELDS)
        .ok_or_else(|| "上传表单字段无效".to_string())?;
    let field_entries = match multipart.get("field_entries") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) => Some(items),
        Some(_) => return Err("上传表单字段列表无效".to_string()),
    };
    let files: Vec<File> =
        serde_json::from_value(multipart.get("files").cloned().unwrap_or(Value::Null))
            .map_err(|_| "上传文件列表无效".to_string())?;
    if files.is_empty() || files.len() > 16 {
        return Err("上传表单需要 1 至 16 个内联文件".to_string());
    }
    let mut total = 0usize;
    let mut field_count = 0usize;
    let mut form = reqwest::multipart::Form::new();
    for (name, value) in fields {
        if !safe_token(name) {
            return Err("上传表单字段名无效".to_string());
        }
        if let Value::Array(items) = value {
            for item in items {
                let Some(text) = scalar_text(item)? else {
                    continue;
                };
                field_count += 1;
                if field_count > MAX_FIELDS {
                    return Err("上传表单字段数量过多".to_string());
                }
                total = total.saturating_add(text.len());
                if total > MAX_BYTES {
                    return Err("上传总大小超过 28 MiB".to_string());
                }
                form = form.text(name.clone(), text);
            }
            continue;
        }
        let Some(text) = scalar_text(value)? else {
            continue;
        };
        field_count += 1;
        if field_count > MAX_FIELDS {
            return Err("上传表单字段数量过多".to_string());
        }
        total = total.saturating_add(text.len());
        if total > MAX_BYTES {
            return Err("上传总大小超过 28 MiB".to_string());
        }
        form = form.text(name.clone(), text);
    }
    if let Some(entries) = field_entries {
        for entry in entries {
            let Some(pair) = entry.as_array().filter(|pair| pair.len() == 2) else {
                return Err("上传表单字段项格式无效".to_string());
            };
            let Some(name) = pair[0].as_str().filter(|name| safe_token(name)) else {
                return Err("上传表单字段名无效".to_string());
            };
            let Some(text) = scalar_text(&pair[1])? else {
                continue;
            };
            field_count += 1;
            if field_count > MAX_FIELDS {
                return Err("上传表单字段数量过多".to_string());
            }
            total = total.saturating_add(text.len());
            if total > MAX_BYTES {
                return Err("上传总大小超过 28 MiB".to_string());
            }
            form = form.text(name.to_string(), text);
        }
    }
    for file in files {
        if !safe_token(&file.field)
            || !safe_token(&file.filename)
            || file.base64.len() > MAX_BYTES * 4 / 3 + 4
        {
            return Err("上传文件名或大小无效".to_string());
        }
        let data = base64::engine::general_purpose::STANDARD
            .decode(&file.base64)
            .map_err(|_| "上传文件不是合法 base64".to_string())?;
        total = total.saturating_add(data.len());
        if data.is_empty() || total > MAX_BYTES {
            return Err("上传文件为空或总大小超过 28 MiB".to_string());
        }
        let part = reqwest::multipart::Part::bytes(data)
            .file_name(file.filename)
            .mime_str(&file.content_type)
            .map_err(|_| "上传文件类型无效".to_string())?;
        form = form.part(file.field, part);
    }
    Ok(form)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_form_accepts_repeated_field_entries_and_file() {
        let wav_b64 = base64::engine::general_purpose::STANDARD.encode(b"RIFFdemo");
        let envelope = json!({
            "multipart": {
                "fields": {},
                "field_entries": [
                    ["model", "whisper-1"],
                    ["timestamp_granularities[]", "word"],
                    ["timestamp_granularities[]", "segment"],
                    ["languages[]", "zh"],
                    ["languages[]", "en"]
                ],
                "files": [{
                    "field": "file",
                    "filename": "speech.wav",
                    "content_type": "audio/wav",
                    "base64": wav_b64
                }]
            }
        });
        assert!(request_form(&envelope.to_string()).is_ok());
    }

    #[test]
    fn request_form_rejects_invalid_field_name_and_empty_file() {
        let bad_field = json!({
            "multipart": {
                "fields": {},
                "field_entries": [["bad\r\nname", "x"]],
                "files": [{
                    "field": "file",
                    "filename": "speech.wav",
                    "content_type": "audio/wav",
                    "base64": base64::engine::general_purpose::STANDARD.encode(b"ok")
                }]
            }
        });
        assert!(request_form(&bad_field.to_string()).is_err());

        let empty_file = json!({
            "multipart": {
                "fields": { "model": "whisper-1" },
                "files": [{
                    "field": "file",
                    "filename": "speech.wav",
                    "content_type": "audio/wav",
                    "base64": ""
                }]
            }
        });
        assert!(request_form(&empty_file.to_string()).is_err());
    }
}
