#[path = r"..\..\..\src\bookmarks.rs"]
pub mod bookmarks;
#[path = r"..\..\..\src\export.rs"]
pub mod export;
#[path = r"..\..\..\src\filter.rs"]
pub mod filter;
#[path = r"..\..\..\src\lines.rs"]
mod lines;
pub mod reader;
#[path = r"..\..\..\src\source.rs"]
pub mod source;

#[cfg(test)]
mod fixture {
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    pub struct Fixture {
        pub path: PathBuf,
    }

    impl Fixture {
        pub fn new() -> Self {
            static NUMBER: AtomicUsize = AtomicUsize::new(0);
            let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("src")
                .join(format!(
                    ".preview-test-{}-{}",
                    std::process::id(),
                    NUMBER.fetch_add(1, Ordering::Relaxed)
                ));
            fs::create_dir(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.path).unwrap();
        }
    }
}
