//! Permanent full-resolution offline artwork cache,
//! ported from `shared/src/jvmSharedMain/kotlin/com/recordlabs/desktop/data/WindowsOfflineArtworkCache.kt`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::range::{artwork_download_candidates, safe_token};

#[derive(Debug, Clone)]
pub struct OfflineArtworkCache {
    directory: PathBuf,
}

impl OfflineArtworkCache {
    pub fn new(storage_dir: &Path) -> Self {
        Self {
            directory: storage_dir.join("offline").join("artwork"),
        }
    }

    pub fn file(&self, track_id: &str) -> PathBuf {
        self.directory
            .join(format!("{}.image", safe_token(track_id)))
    }

    pub fn download(&self, track_id: &str, artwork_url: Option<&str>) -> Option<PathBuf> {
        let target = self.file(track_id);
        if target.is_file() && fs::metadata(&target).is_ok_and(|m| m.len() >= 16_384) {
            return Some(target);
        }
        self.download_force_upgrade(track_id, artwork_url)
    }

    pub fn download_force_upgrade(
        &self,
        track_id: &str,
        artwork_url: Option<&str>,
    ) -> Option<PathBuf> {
        let url = artwork_url.filter(|u| !rl_jvm::is_blank(u))?;
        let target = self.file(track_id);
        let existing_len = fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
        let candidates = artwork_download_candidates(url);

        let fetch_url =
            |cand: &str, ip_family: ureq::config::IpFamily| -> Result<Option<Vec<u8>>, ()> {
                let config = ureq::Agent::config_builder()
                    .ip_family(ip_family)
                    .timeout_connect(Some(Duration::from_secs(8)))
                    .timeout_recv_body(Some(Duration::from_secs(20)))
                    .http_status_as_error(false)
                    .build();
                let agent: ureq::Agent = config.into();
                let mut resp = agent.get(cand).call().map_err(|_| ())?;
                if !resp.status().is_success() {
                    return Ok(None);
                }
                let bytes = resp.body_mut().read_to_vec().map_err(|_| ())?;
                Ok(Some(bytes))
            };

        let mut downloaded: Option<Vec<u8>> = None;
        for cand in &candidates {
            let bytes = match fetch_url(cand, ureq::config::IpFamily::Ipv4Only) {
                Ok(opt) => opt,
                Err(()) => fetch_url(cand, ureq::config::IpFamily::Any).ok().flatten(),
            };
            if let Some(b) = bytes
                && b.len() >= 512
            {
                downloaded = Some(b);
                break;
            }
        }

        let Some(bytes) = downloaded else {
            return (existing_len > 0).then_some(target);
        };
        if existing_len == 0 || (bytes.len() as u64) >= existing_len {
            let _ = rl_store::storage::atomic_write(&target, &bytes);
        }
        Some(target)
    }

    pub fn remove(&self, track_id: &str) -> io::Result<()> {
        let target = self.file(track_id);
        if target.is_file() {
            fs::remove_file(target)?;
        }
        Ok(())
    }
}
