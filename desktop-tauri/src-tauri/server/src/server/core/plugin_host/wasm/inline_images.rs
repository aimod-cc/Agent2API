use agent2api_provider_protocol as proto;
use base64::Engine;
use image::{codecs::jpeg::JpegEncoder,imageops::FilterType,DynamicImage,ImageDecoder as _,ImageReader,Limits};
use serde_json::{json,Value};
use std::io::Cursor;
/// 解码上限：边长 8192、解码缓冲 128 MiB；像素量另按 RGBA8 折算（每像素 4 字节）计入同一个上限。
const MAX_DECODE_BYTES:u64=128*1024*1024;

pub(super) async fn prepare(body: &mut Value,options: &super::manifest::Options) -> Result<(),proto::WireError> {
    if options.provider != "catpaw" {return Ok(());}
    let policy = super::managed_task::OrdinaryPolicy::from_options(options)?;
    let mut downloaded = 0usize;
    let messages=body["messages"].as_array_mut().ok_or_else(invalid)?;
    let mut count=0usize;
    let mut total=0usize;
    for message in messages {
        let user = message["role"] == "user";
        let Some(parts)=message["content"].as_array_mut() else {continue;};
        for part in parts {
            if !matches!(part["type"].as_str(),Some("image_url"|"input_image"|"image")){continue;}
            if !user {return Err(invalid());}
            count+=1;if count>10{return Err(invalid());}
            let raw=if part["type"]=="image"&&part["source"]["type"]=="base64" {
                format!("data:{};base64,{}",part["source"]["media_type"].as_str().ok_or_else(invalid)?,part["source"]["data"].as_str().ok_or_else(invalid)?)
            } else {part["image_url"].as_str().or_else(||part["image_url"]["url"].as_str()).or_else(||part["image_url"].is_null().then(||part["url"].as_str()).flatten()).ok_or_else(invalid)?.to_string()};
            total+=raw.len();if total>32*1024*1024{return Err(invalid());}
            let detail=part["image_url"]["detail"].as_str().filter(|detail|matches!(*detail,"auto"|"low"|"high")).unwrap_or("auto").to_string();
            let raw=if raw.starts_with("https://") {
                let remaining = (32usize * 1024 * 1024).saturating_sub(downloaded);
                let image=super::resource_fetch::download(&raw,remaining.min(6*1024*1024),&mut downloaded,policy,&super::resource_fetch::Egress::default()).await?;
                format!("data:{};base64,{}",image.mime,base64::engine::general_purpose::STANDARD.encode(image.bytes))
            } else { raw };
            let image=crate::server::core::blocking::run(move||normalize(&raw)).await.map_err(|_|invalid())??;
            *part=json!({"type":"image_url","image_url":{"url":image,"detail":detail}});
        }
    }
    Ok(())
}
fn normalize(raw: &str)->Result<String,proto::WireError>{
    let (header,encoded)=raw.split_once(',').ok_or_else(invalid)?;
    if !matches!(header,"data:image/png;base64"|"data:image/jpeg;base64"|"data:image/jpg;base64"|"data:image/webp;base64")||encoded.len()>8*1024*1024{return Err(invalid());}
    let bytes=base64::engine::general_purpose::STANDARD.decode(encoded).map_err(|_|invalid())?;
    let mut reader=ImageReader::new(Cursor::new(&bytes)).with_guessed_format().map_err(|_|invalid())?;
    let mut limits=Limits::default();limits.max_image_width=Some(8192);limits.max_image_height=Some(8192);limits.max_alloc=Some(MAX_DECODE_BYTES);reader.limits(limits);
    // 解码器只建这一次（带上面的 limits），先读尺寸头：解码缓冲（即 `ImageReader::decode` 里的
    // max_alloc 检查，WebP 解码器的 set_limits 只核对宽高）、或像素量按 RGBA8 折算超过解码上限的
    // 图直接拒收，不解码——灰度 / RGB 图的解码缓冲更薄，可后面的重采样开销只跟像素数走
    let decoder=reader.into_decoder().map_err(|_|invalid())?;
    let (width,height)=decoder.dimensions();
    if decoder.total_bytes()>MAX_DECODE_BYTES||u64::from(width)*u64::from(height)*4>MAX_DECODE_BYTES{return Err(invalid());}
    let image=DynamicImage::from_decoder(decoder).map_err(|_|invalid())?;
    if encoded.len()<60*1024{return Ok(raw.to_string());}
    let mut dimension=1568u32;let mut quality=80u8;let mut best=Vec::new();
    for attempt in 0..8 {
        let image=if image.width()>dimension||image.height()>dimension{image.resize(dimension,dimension,FilterType::Lanczos3)}else{image.clone()};
        let rgba=image.to_rgba8();
        let rgb=image::RgbImage::from_fn(rgba.width(),rgba.height(),|x,y|{let p=rgba.get_pixel(x,y);let alpha=p[3] as u16;image::Rgb([
            ((p[0] as u16*alpha+255*(255-alpha))/255) as u8,((p[1] as u16*alpha+255*(255-alpha))/255) as u8,((p[2] as u16*alpha+255*(255-alpha))/255) as u8])});
        let mut output=Vec::new();JpegEncoder::new_with_quality(&mut output,quality).encode_image(&rgb).map_err(|_|invalid())?;
        best=output;if best.len()<=120*1024{break;}
        quality=quality.saturating_sub(15).max(55);if attempt>=1{dimension=(dimension*3/4).max(448);}
    }
    if best.len()>120*1024{return Err(invalid());}
    if best.len()>=bytes.len() && encoded.len()<=120*1024{return Ok(raw.to_string());}
    Ok(format!("data:image/jpeg;base64,{}",base64::engine::general_purpose::STANDARD.encode(best)))
}
fn invalid()->proto::WireError{proto::WireError::with_code("CatPaw 图片需为有效 PNG、JPEG 或 WebP 内联数据或 HTTPS 公网图片，数量、尺寸或大小超过限制","unsupported_parameter")}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};

    /// 把一张 8 位灰度图的像素缓冲编成 PNG，包成内联图的 data URI。
    fn luma_png_uri(width: u32, height: u32, pixels: &[u8]) -> String {
        let mut png = Vec::new();
        PngEncoder::new(&mut png).write_image(pixels, width, height, ExtendedColorType::L8).expect("测试夹具的 PNG 编码不应失败");
        format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png))
    }

    fn rejected(uri: &str) -> bool {
        matches!(normalize(uri), Err(error) if error.code.as_deref() == Some("unsupported_parameter"))
    }

    #[test]
    fn decode_limit_rejects_image_with_more_pixels_than_budget() {
        // 8192×4097：两边都没超 8192，灰度图的解码缓冲（约 32 MiB）也没超 128 MiB，
        // 但像素量按 RGBA8 折算（每像素 4 字节）已越过上限，不该解码
        assert!(rejected(&luma_png_uri(8192, 4097, &vec![0; 8192 * 4097])));
    }

    #[test]
    fn decode_limit_keeps_image_within_pixel_budget() {
        let uri = luma_png_uri(2048, 2048, &vec![0; 2048 * 2048]);
        assert!(normalize(&uri).is_ok_and(|next| next == uri), "像素量在上限内的图应原样放行");
    }

    #[test]
    fn decode_limit_rejects_image_wider_than_8192() {
        assert!(rejected(&luma_png_uri(8193, 1, &vec![0; 8193])));
    }

    #[test]
    fn decode_limit_still_compresses_image_above_60_kib() {
        // 横向渐变 + 每像素随机的 0/1 抖动：PNG 压不动（base64 过 60 KiB 才进压缩分支），
        // JPEG 一平滑就小了（≤ 120 KiB 才算成功）；边长不到 1568，不走缩放。
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let mut dither = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) % 2) as u32
        };
        let mut pixels = Vec::with_capacity(600 * 600);
        for y in 0..600u32 {
            for x in 0..600u32 {
                pixels.push((x % 250 + y % 3 + dither()) as u8);
            }
        }
        let uri = luma_png_uri(600, 600, &pixels);
        assert!(normalize(&uri).is_ok_and(|next| next.starts_with("data:image/jpeg;base64,")), "≥ 60 KiB 的图应照常压成 JPEG");
    }
}
