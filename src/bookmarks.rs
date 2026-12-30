use crate::{
    export::Rows,
    filter::{Detail, Preview},
    reader::Snapshot,
};
use std::{path::PathBuf, sync::Arc};

pub struct Bookmark {
    pub path: PathBuf,
    pub generation: u64,
    pub detail: Arc<Detail>,
    pub preview: Preview,
}

#[derive(Default)]
pub struct Bookmarks {
    pub items: Vec<Bookmark>,
    pub selected: usize,
}

impl Bookmarks {
    pub fn index(&self, generation: u64, number: u64) -> Option<usize> {
        self.items
            .iter()
            .position(|item| item.generation == generation && item.detail.number == number)
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.items.len() {
            self.items.remove(index);
            if index < self.selected || self.selected == self.items.len() {
                self.selected = self.selected.saturating_sub(1);
            }
        }
    }

    pub fn toggle(&mut self, view: &Snapshot) -> Result<&'static str, &'static str> {
        let stamp = view.stamp.as_ref().ok_or("Open a log first.")?;
        let detail = view
            .page
            .detail
            .as_ref()
            .ok_or("Select a matching line first.")?;
        if let Some(i) = self.index(view.generation, detail.number) {
            self.remove(i);
            return Ok("Bookmark removed.");
        }
        if detail.span.clipped() || detail.lossy {
            return Err("The display is incomplete. Export this line to keep the original bytes.");
        }
        let used: usize = self.items.iter().map(|mark| mark.detail.memory()).sum();
        if self.items.len() >= 500 || used + detail.memory() > 16 * 1024 * 1024 {
            return Err("Bookmark limit reached. Export or remove some snapshots first.");
        }
        let end = detail.raw.floor_char_boundary(detail.raw.len().min(512));
        let mut excerpt = detail.raw[..end].replace(['\t', '\r', '\0'], " ");
        if end < detail.raw.len() {
            excerpt.push('…');
        }
        self.selected = self.items.len();
        self.items.push(Bookmark {
            path: stamp.path.clone(),
            generation: view.generation,
            detail: detail.clone(),
            preview: Preview {
                number: detail.number,
                span: detail.span,
                level: detail.level,
                excerpt,
                highlight: None,
            },
        });
        Ok(if detail.span.complete {
            "Line bookmarked for this session."
        } else {
            "Partial line bookmarked as it reads now."
        })
    }

    pub fn export(&self) -> Rows {
        Rows::Bookmarks(self.items.iter().map(|mark| mark.detail.clone()).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        filter::Filter,
        fixture::Fixture,
        lines::{Line, Span},
        reader::Page,
        source::Source,
    };
    use std::fs;

    #[test]
    fn bookmarks_keep_text_when_generations_share_line_numbers() {
        let dir = Fixture::new();
        let path = dir.path.join("log");
        let mut bookmarks = Bookmarks::default();
        for (generation, text) in [(1, "before\n"), (2, "after\n")] {
            fs::write(&path, text).unwrap();
            let stamp = Source::open(&path).unwrap().stamp;
            let line = Line {
                span: Span {
                    offset: 0,
                    len: stamp.len,
                    complete: true,
                },
                bytes: text.as_bytes(),
            };
            let row = Filter::compile(&Default::default())
                .unwrap()
                .preview(1, line);
            let detail = Arc::new(Detail::new(&row, line));
            let snapshot = Snapshot {
                stamp: Some(stamp),
                generation,
                page: Arc::new(Page {
                    detail: Some(detail),
                    ..Default::default()
                }),
                ..Default::default()
            };
            bookmarks.toggle(&snapshot).unwrap();
        }
        let Rows::Bookmarks(rows) = bookmarks.export() else {
            unreachable!()
        };
        assert_eq!(rows[0].raw, "before");
        assert_eq!(rows[1].raw, "after");
        bookmarks.remove(0);
        assert_eq!(bookmarks.items[bookmarks.selected].generation, 2);
        assert_eq!(bookmarks.index(1, 1), None);
    }
}
