use anyhow::Result;
use std::path::Path;

use crate::utils::http::HttpClient;

pub struct Downloader {
    client: HttpClient,
}

impl Downloader {
    pub fn new() -> Result<Self> {
        Ok(Self {
            client: HttpClient::new()?,
        })
    }

    pub async fn download(&self, url: &str, dest: &Path) -> Result<()> {
        log::debug!("Downloading from {} to {:?}", url, dest);

        // Ensure parent directory exists
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }

        self.client.download_file(url, dest).await?;

        log::debug!("Download completed");
        Ok(())
    }

    /// The package's archive, with a bar on a terminal; the size and the time it took.
    pub async fn download_with_progress(
        &self,
        url: &str,
        dest: &Path,
        name: &str,
    ) -> Result<(u64, std::time::Duration)> {
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let started = std::time::Instant::now();
        let bar = crate::utils::ui::download_bar(name);
        let result = self
            .client
            .download_file_with_progress(url, dest, Some(&bar))
            .await;
        bar.finish_and_clear();
        Ok((result?, started.elapsed()))
    }

    pub async fn download_text(&self, url: &str) -> Result<String> {
        log::debug!("Downloading text from {}", url);
        self.client.get_text(url).await
    }
}
