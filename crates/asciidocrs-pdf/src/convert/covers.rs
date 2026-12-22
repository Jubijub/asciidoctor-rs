//! The covers (`ink_cover_page`) and what is drawn behind and over the pages
//! (`init_page`'s background colour and image, `stamp_foreground_image`).

use super::*;

/// An image covering a page (a cover, a background): its data, the size it is drawn at, and
/// where on the page.
#[derive(Clone)]
pub(super) struct PageImage {
    pub data: Rc<Vec<u8>>,
    pub width: f32,
    pub height: f32,
    /// How far right and down it is, from 0 (left, top) to 1; centred by default.
    pub position: (f32, f32),
    /// The page to take, from 1, when the data is a PDF file (a cover's).
    pub page: usize,
}

/// `resolve_background_position`: `top left`, `center`, `bottom`...; `None` for anything else.
fn background_position(value: &str) -> Option<(f32, f32)> {
    let (mut x, mut y, mut center) = (None, None, false);
    for word in value.split_whitespace().take(2) {
        match word {
            "left" => x = Some(0.0),
            "right" => x = Some(1.0),
            "top" => y = Some(0.0),
            "bottom" => y = Some(1.0),
            "center" => center = true,
            _ => {}
        }
    }
    match (x, y) {
        (Some(x), Some(y)) => Some((x, y)),
        (None, None) if !center => None,
        // one word, or one with `center`
        _ if center || !value.trim().contains(' ') => Some((x.unwrap_or(0.5), y.unwrap_or(0.5))),
        _ => None,
    }
}

impl Layout<'_> {
    /// `resolve_background_image`: the image a document attribute (`key`) or the theme
    /// (`theme_key`) names, an image macro (`image:path[alt,width]`, from `imagesdir`) or a
    /// path (from the document's directory; the theme's from its directory), fitted to the page
    /// (`fit`, else `contain`). `Some(None)` for the blank cover a `symbolic` value (`''`) asks
    /// for; `None` without one, for `none`, `~`, or an image that can't be read.
    pub(super) fn page_image(
        &self,
        key: &str,
        theme_key: &str,
        symbolic: bool,
    ) -> Option<Option<PageImage>> {
        self.fitted_image(
            key,
            theme_key,
            symbolic,
            (self.pages.width, self.pages.height),
        )
    }

    /// [`Self::page_image`] fitted to a container of the given size.
    pub(super) fn fitted_image(
        &self,
        key: &str,
        theme_key: &str,
        symbolic: bool,
        container: (f32, f32),
    ) -> Option<Option<PageImage>> {
        let (value, from_theme) = match self.doc_attr(key).filter(|_| !key.is_empty()) {
            Some(v) => (v.to_owned(), false),
            None => (running::value_string(self.theme.get(theme_key)?), true),
        };
        if symbolic && value.is_empty() {
            return Some(None);
        }
        if value.is_empty() || value == "none" || value == "~" {
            return None;
        }
        let (path, attrlist, macro_form) = match image_macro(&value) {
            Some((path, attrs)) => (path, attrs, true),
            None => (value.clone(), String::new(), false),
        };
        let path = if from_theme {
            self.parse
                .attributes
                .at(self.parse.source.len() + 1)
                .substitute(&path)
        } else {
            path
        };
        let data = if from_theme {
            self.read_theme_image(&path)
        } else if macro_form {
            self.read_image(&path, None)
        } else {
            self.read_image(&path, Some(""))
        };
        let Some(data) = data else {
            eprintln!(
                "asciidocrs-pdf: WARNING: {} not found or readable: {path}",
                key.replace('-', " ")
            );
            return None;
        };
        let list = asciidocrs_parser::attrlist::AttrList::parse(&attrlist);
        let attr = |n: &str| -> Option<&str> {
            list.get(n).or_else(|| {
                let k = ["alt", "width"].iter().position(|p| *p == n)?;
                list.positional.get(k)?.as_deref()
            })
        };
        if crate::page::is_pdf(&data) {
            return Some(Some(PageImage {
                data,
                width: 0.0,
                height: 0.0,
                position: (0.5, 0.5),
                page: attr("page")
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(1)
                    .max(1),
            }));
        }
        let position = attr("position")
            .and_then(background_position)
            .unwrap_or((0.5, 0.5));
        let fit = |n: &str| attr(n).or(if n == "fit" { Some("contain") } else { None });
        let (width, height) = self.fit_image(&data, &fit, container)?;
        Some(Some(PageImage {
            data,
            width,
            height,
            position,
            page: 1,
        }))
    }

    /// Draws an image at its place on a page (before what is on it).
    fn page_image_on(&mut self, page: usize, image: &PageImage, before: bool) {
        if crate::page::is_pdf(&image.data) || self.pages.pages[page].import.is_some() {
            return;
        }
        let op = Op::Image {
            x: (self.pages.width - image.width) * image.position.0,
            y: (self.pages.height - image.height) * image.position.1,
            w: image.width,
            h: image.height,
            data: image.data.clone(),
        };
        let ops = &mut self.pages.pages[page].ops;
        if before {
            ops.insert(0, op);
        } else {
            ops.push(op);
        }
    }

    /// The front cover (`front-cover-image`, the theme's `cover_front_image`): a page of its
    /// own, the image on it (or blank). Whether there is one.
    pub(super) fn front_cover(&mut self) -> bool {
        let Some(image) = self.page_image("front-cover-image", "cover_front_image", true) else {
            return false;
        };
        if let Some(image) = &image
            && !self.cover_page(image, "front")
        {
            return false;
        }
        self.new_page();
        true
    }

    /// The back cover (`back-cover-image`, the theme's `cover_back_image`): a last page.
    pub(super) fn back_cover(&mut self) {
        let Some(image) = self.page_image("back-cover-image", "cover_back_image", true) else {
            return;
        };
        self.pages.cursor = self.pages.pages.len() - 1;
        self.new_page();
        if let Some(image) = &image
            && !self.cover_page(image, "back")
        {
            self.pages.pages.pop();
        }
    }

    /// Puts a cover on the current page: an image, or a page of a PDF file, in place of the
    /// page. Whether there is one.
    fn cover_page(&mut self, image: &PageImage, face: &str) -> bool {
        let page = self.pages.cursor;
        if !crate::page::is_pdf(&image.data) {
            self.page_image_on(page, image, false);
            return true;
        }
        let imported = self.import_page(&image.data, image.page);
        if !imported {
            eprintln!(
                "asciidocrs-pdf: WARNING: {face} cover image: no page {} in the PDF file, or it \
                 can't be read",
                image.page
            );
        }
        imported
    }

    /// Makes the current page a page of a PDF file (`number` from 1), as it is there
    /// (`import_page`). Whether the file has it.
    pub(super) fn import_page(&mut self, data: &Rc<Vec<u8>>, number: usize) -> bool {
        let key = Rc::as_ptr(data) as usize;
        let file = match self.pdf_files.get(&key) {
            Some((_, file)) => file.clone(),
            None => {
                let file = crate::page::PdfFile::new(data.to_vec()).map(Rc::new);
                // the data is kept, so that its address stays its own
                self.pdf_files.insert(key, (data.clone(), file.clone()));
                file
            }
        };
        let Some(file) = file.filter(|f| (1..=f.count()).contains(&number)) else {
            return false;
        };
        let page = self.pages.current();
        page.ops.clear();
        page.import = Some(crate::page::PdfPage {
            file,
            index: number - 1,
        });
        true
    }

    /// What is behind the pages but the covers (`init_page`): the page background colour
    /// (`page_background_color`, not white) and image (`page-background-image`, its `-recto`
    /// and `-verso`), the title page's own (`title_page_background_color`,
    /// `title-page-background-image`); and over them the foreground image
    /// (`page-foreground-image`).
    pub(super) fn page_backgrounds(&mut self, covers: (bool, bool)) {
        let count = self.pages.pages.len();
        let first = usize::from(covers.0);
        let last = count - usize::from(covers.1);
        let color = self
            .color("page_background_color")
            .filter(|c| *c != [255, 255, 255]);
        let image = self.page_image("page-background-image", "page_background_image", false);
        let recto = self
            .page_image(
                "page-background-image-recto",
                "page_background_image_recto",
                false,
            )
            .or_else(|| image.clone());
        let verso = self
            .page_image(
                "page-background-image-verso",
                "page_background_image_verso",
                false,
            )
            .or_else(|| image.clone());
        let title_color = self.color("title_page_background_color");
        let title_image = self.page_image(
            "title-page-background-image",
            "title_page_background_image",
            false,
        );
        let title = self.title_page.then_some(first);
        for page in first..last {
            if self.pages.pages[page].import.is_some() {
                continue;
            }
            let is_title = title == Some(page);
            // the side, as the page number counts (physical)
            let side = if (page + 1) % 2 == 0 { &verso } else { &recto };
            let image = if is_title {
                title_image.as_ref().or(side.as_ref())
            } else {
                side.as_ref()
            };
            if let Some(Some(image)) = image {
                self.page_image_on(page, image, true);
            }
            let fill = if is_title {
                title_color.or(color)
            } else {
                color
            };
            if let Some(fill) = fill {
                self.pages.pages[page].ops.insert(
                    0,
                    Op::Rect {
                        x: 0.0,
                        y: 0.0,
                        w: self.pages.width,
                        h: self.pages.height,
                        fill: Some(fill),
                        stroke: None,
                        radius: 0.0,
                        dash: None,
                    },
                );
            }
        }
        if let Some(Some(foreground)) =
            self.page_image("page-foreground-image", "page_foreground_image", false)
        {
            for page in first..last {
                self.page_image_on(page, &foreground, false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::background_position;

    #[test]
    fn positions() {
        assert_eq!(background_position("top right"), Some((1.0, 0.0)));
        assert_eq!(background_position("center left"), Some((0.0, 0.5)));
        assert_eq!(background_position("bottom"), Some((0.5, 1.0)));
        assert_eq!(background_position("center"), Some((0.5, 0.5)));
        assert_eq!(background_position("left right"), None);
        assert_eq!(background_position("middle"), None);
    }
}
