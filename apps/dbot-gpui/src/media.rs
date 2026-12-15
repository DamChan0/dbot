use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;

use gpui::{
    Context, FontWeight, HighlightStyle, ObjectFit, RenderImage, SharedString, StyledText, canvas,
    prelude::*, px, rgb,
};

use crate::{ACCENT, CARD, Dbot, button, session::basename};

#[derive(Clone)]
pub enum FileOrigin {
    Chat(PathBuf),
    Task(PathBuf),
}

#[derive(Clone)]
struct Attachment {
    origin: FileOrigin,
    raw: PathBuf,
}

impl Attachment {
    fn resolve(&self) -> Option<PathBuf> {
        let canonical = match &self.origin {
            FileOrigin::Chat(dir) => {
                if self.raw.parent()? != dir || !self.raw.symlink_metadata().ok()?.is_file() {
                    return None;
                }
                let path = self.raw.canonicalize().ok()?;
                (path.parent()? == dir.canonicalize().ok()?).then_some(path)?
            }
            FileOrigin::Task(_) if self.raw.is_absolute() => self.raw.canonicalize().ok()?,
            FileOrigin::Task(dir) => {
                let dir = dir.canonicalize().ok()?;
                let path = dir.join(&self.raw).canonicalize().ok()?;
                path.starts_with(&dir).then_some(path)?
            }
        };
        canonical.is_file().then_some(canonical)
    }

    fn image(&self) -> bool {
        self.raw.extension().is_some_and(|ext| {
            ["png", "jpg", "jpeg", "gif", "webp", "bmp", "avif"]
                .iter()
                .any(|x| ext.eq_ignore_ascii_case(x))
        })
    }
}

fn thumbnail(source: Attachment) -> Option<Arc<RenderImage>> {
    let path = source.resolve()?;
    if path.metadata().ok()?.len() > 8 * 1024 * 1024 {
        return None;
    }
    let mut reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(24 * 1024 * 1024);
    reader.limits(limits);
    let mut rgba = reader.decode().ok()?.thumbnail(96, 96).into_rgba8();
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([image::Frame::new(rgba)])))
}

pub fn file_link(
    origin: FileOrigin,
    raw: PathBuf,
    cx: &mut Context<Dbot>,
) -> gpui::Stateful<gpui::Div> {
    let attachment = Attachment { origin, raw };
    button(
        gpui::ElementId::Name(attachment.raw.to_string_lossy().into_owned().into()),
        basename(&attachment.raw),
    )
    .when(attachment.image(), |p| {
        let key = gpui::SharedString::from(format!("thumbnail:{}", attachment.raw.display()));
        let source = attachment.clone();
        p.child(
            canvas(
                move |bounds, window, cx| {
                    // Offscreen chat history must not start decodes or take atlas space.
                    if !window.content_mask().bounds.intersects(&bounds) {
                        return None;
                    }
                    window
                        .use_keyed_state(key, cx, |_, cx| {
                            cx.on_release(|image: &mut Option<Arc<RenderImage>>, cx| {
                                if let Some(image) = image.take() {
                                    cx.defer(|cx| cx.drop_image(image, None));
                                }
                            })
                            .detach();
                            let decode = cx.background_spawn(async move { thumbnail(source) });
                            cx.spawn(async move |state, cx| {
                                let image = decode.await;
                                let _ = state.update(cx, |value, cx| {
                                    *value = image;
                                    cx.notify();
                                });
                            })
                            .detach();
                            None
                        })
                        .read(cx)
                        .clone()
                },
                |bounds, image, window, _| {
                    if let Some(image) = image {
                        let bounds = ObjectFit::Contain.get_bounds(bounds, image.size(0));
                        let _ = window.paint_image(bounds, Default::default(), image, 0, false);
                    }
                },
            )
            .w(px(96.))
            .h(px(64.)),
        )
    })
    .on_click(cx.listener(move |_, _, _, cx| {
        let attachment = attachment.clone();
        let open = cx.background_spawn(async move {
            let path = attachment
                .resolve()
                .ok_or("첨부 파일을 찾을 수 없습니다".to_owned())?;
            let status = Command::new("xdg-open")
                .arg(path)
                .stdin(Stdio::null())
                .status()
                .map_err(|e| e.to_string())?;
            if status.success() {
                Ok(())
            } else {
                Err(format!("첨부 파일을 열 수 없습니다: {status}"))
            }
        });
        cx.spawn(async move |view, cx| {
            if let Err(error) = open.await {
                let _ = view.update(cx, |v, cx| {
                    v.error = Some(error);
                    cx.notify();
                });
            }
        })
        .detach();
    }))
}

pub fn message(src: &SharedString) -> StyledText {
    if !src.contains(['`', '*', '#']) {
        return StyledText::new(src.clone());
    }
    let mut highlights = Vec::new();
    let mut output = String::with_capacity(src.len());
    let mut fenced = false;
    let code = HighlightStyle {
        color: Some(rgb(ACCENT).into()),
        background_color: Some(rgb(CARD).into()),
        ..Default::default()
    };
    let bold = HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        ..Default::default()
    };
    for line in src.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            let start = output.len();
            output.push_str(line);
            highlights.push((start..output.len(), code));
            continue;
        }
        let mut rest = line;
        if let Some(heading) = rest.trim_start_matches('#').strip_prefix(' ')
            && line.starts_with('#')
        {
            rest = heading;
        }
        while let Some(start) = rest.find(['`', '*']) {
            output.push_str(&rest[..start]);
            rest = &rest[start..];
            let (delimiter, style) = if rest.starts_with("**") {
                ("**", bold)
            } else if rest.starts_with('`') {
                ("`", code)
            } else {
                output.push('*');
                rest = &rest[1..];
                continue;
            };
            let part = &rest[delimiter.len()..];
            if let Some(end) = part.find(delimiter)
                && end != 0
            {
                let start = output.len();
                output.push_str(&part[..end]);
                highlights.push((start..output.len(), style));
                rest = &part[end + delimiter.len()..];
            } else {
                output.push_str(delimiter);
                rest = part;
            }
        }
        output.push_str(rest);
    }
    StyledText::new(output).with_highlights(highlights)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_and_relative_result_attachments_cannot_escape_their_directory() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("files");
        let outside = root.path().join("outside.txt");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(&outside, "outside").unwrap();
        std::fs::write(dir.join("inside.txt"), "inside").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("link.txt")).unwrap();
        for (origin, raw) in [
            (FileOrigin::Chat(dir.clone()), outside.clone()),
            (FileOrigin::Chat(dir.clone()), dir.join("link.txt")),
            (FileOrigin::Task(dir.clone()), PathBuf::from("link.txt")),
            (
                FileOrigin::Task(dir.clone()),
                PathBuf::from("../outside.txt"),
            ),
        ] {
            assert!((Attachment { origin, raw }).resolve().is_none());
        }
        assert_eq!(
            (Attachment {
                origin: FileOrigin::Chat(dir.clone()),
                raw: dir.join("inside.txt")
            })
            .resolve(),
            Some(dir.join("inside.txt"))
        );
        assert_eq!(
            (Attachment {
                origin: FileOrigin::Task(dir),
                raw: outside.clone()
            })
            .resolve(),
            Some(outside)
        );
    }
}
