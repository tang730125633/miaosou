use std::{fs, io::Read, path::Path};
pub enum Preview {
    Text(String),
    Image {
        width: u32,
        height: u32,
        bgra: Vec<u8>,
    },
}
pub fn load(path: &Path) -> Result<Preview, String> {
    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.is_dir() {
        let names = fs::read_dir(path)
            .map_err(|e| e.to_string())?
            .take(101)
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        return Ok(Preview::Text(format!(
            "文件夹：{}\r\n\r\n前 100 项（非递归）：\r\n{}",
            path.display(),
            names.into_iter().take(100).collect::<Vec<_>>().join("\r\n")
        )));
    }
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    if ["png", "jpg", "jpeg", "bmp", "gif", "webp"].contains(&ext.as_str()) {
        if meta.len() > 32 * 1024 * 1024 {
            return Err("图片超过 32MB，请使用外部程序打开".into());
        }
        let mut reader = image::ImageReader::open(path)
            .map_err(|e| e.to_string())?
            .with_guessed_format()
            .map_err(|e| e.to_string())?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(10000);
        limits.max_image_height = Some(10000);
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        let decoded = reader.decode().map_err(|e| e.to_string())?;
        let img = if decoded.width() > 1600 || decoded.height() > 1200 {
            decoded.thumbnail(1600, 1200)
        } else {
            decoded
        }
        .into_rgba8();
        let (w, h) = img.dimensions();
        let mut bgra = img.into_raw();
        for p in bgra.as_chunks_mut::<4>().0 {
            let alpha = p[3] as u32;
            for c in &mut p[..3] {
                *c = ((*c as u32 * alpha + 255 * (255 - alpha)) / 255) as u8;
            }
            p.swap(0, 2);
            p[3] = 255;
        }
        return Ok(Preview::Image {
            width: w,
            height: h,
            bgra,
        });
    }
    if [
        "txt", "md", "log", "old", "json", "toml", "yaml", "yml", "csv", "rs", "cs", "py", "js",
        "html", "xml", "ini", "ps1",
    ]
    .contains(&ext.as_str())
    {
        let mut bytes = Vec::new();
        fs::File::open(path)
            .map_err(|e| e.to_string())?
            .take(256 * 1024)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        let text = if bytes.starts_with(&[255, 254]) {
            let u: Vec<u16> = bytes[2..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect();
            String::from_utf16_lossy(&u)
        } else {
            String::from_utf8_lossy(&bytes)
                .trim_start_matches('\u{feff}')
                .to_owned()
        };
        return Ok(Preview::Text(format!(
            "{}\r\n{} 字节{}\r\n\r\n{}",
            path.display(),
            meta.len(),
            if meta.len() > 256 * 1024 {
                "（只预览前 256KB）"
            } else {
                ""
            },
            text.replace("\r\n", "\n").replace('\n', "\r\n")
        )));
    }
    Ok(Preview::Text(format!(
        "{}\r\n\r\n大小：{} 字节\r\n此格式仅显示文件信息；PDF、Office、CAD 文件请用默认应用打开。",
        path.display(),
        meta.len()
    )))
}
