// SPDX-License-Identifier: GPL-3.0-only
//! Storages and their content, ISO uploads, container templates and OCI images, disks with SMART, ZFS
//! and LVM (StorageApi.kt, IsoUpload.kt). Listing needs Datastore.Audit or Datastore.AllocateSpace on
//! the storage; deleting a backup needs Datastore.Allocate, or Datastore.AllocateSpace plus VM.Backup on
//! its guest; uploading ISOs and downloading templates need Datastore.AllocateTemplate. Disks, ZFS and
//! LVM need Sys.Audit (on / for SMART, ZFS and LVM).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use super::{Pve, PveError, J, form, seg, tasks};

pub const PRIV_ALLOCATE: &str = "Datastore.Allocate";
pub const PRIV_ALLOCATE_SPACE: &str = "Datastore.AllocateSpace";
pub const PRIV_TEMPLATE: &str = "Datastore.AllocateTemplate";
/// Pulling from a registry also needs this on the node.
pub const PRIV_NETWORK: &str = "Sys.AccessNetwork";

/// One storage on one node: GET /nodes/{node}/storage.
#[derive(Clone, Debug, Default)]
pub struct StorageInfo {
    pub node: String,
    pub id: String,
    pub kind: String,
    pub content: Vec<String>,
    pub enabled: bool,
    pub active: bool,
    pub shared: bool,
    pub total: i64,
    pub used: i64,
    pub avail: i64,
}

impl StorageInfo {
    pub fn fraction(&self) -> Option<f64> {
        if self.total > 0 { Some(self.used as f64 / self.total as f64) } else { None }
    }
    pub fn holds(&self, t: &str) -> bool {
        self.content.iter().any(|c| c == t)
    }
}

/// One volume on a storage: GET /nodes/{node}/storage/{storage}/content.
#[derive(Clone, Debug, Default)]
pub struct ContentItem {
    pub volid: String,
    /// backup, iso, vztmpl, images, rootdir, snippets, import.
    pub content: String,
    /// Seconds since the epoch, 0 when unknown.
    pub ctime: i64,
    pub size: i64,
    pub format: String,
    pub vmid: Option<i64>,
    pub notes: String,
    pub protected: bool,
    /// "ok" or "failed" for verified Proxmox Backup Server snapshots.
    pub verification: Option<String>,
}

impl ContentItem {
    /// The name without the storage prefix and directories.
    pub fn name(&self) -> String {
        let after = self.volid.split_once(':').map(|x| x.1).unwrap_or(&self.volid);
        after.rsplit('/').next().unwrap_or(after).to_string()
    }
}

/// A container template from the appliance list: GET /nodes/{node}/aplinfo.
#[derive(Clone, Debug, Default)]
pub struct Appliance {
    pub template: String,
    pub section: String,
    pub os: String,
    pub version: String,
    pub headline: String,
}

fn csv(s: &str) -> Vec<String> {
    s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

pub fn parse_storages(node: &str, data: &Value) -> Vec<StorageInfo> {
    let mut l: Vec<StorageInfo> = data
        .items()
        .iter()
        .filter_map(|o| {
            Some(StorageInfo {
                node: node.to_string(),
                id: o.s("storage")?,
                kind: o.s("type").unwrap_or_default(),
                content: csv(&o.s("content").unwrap_or_default()),
                // "enabled" and "active" are 0/1; missing active means not usable right now.
                enabled: o.i("enabled").unwrap_or(1) != 0,
                active: o.i("active").unwrap_or(0) != 0,
                shared: o.i("shared").unwrap_or(0) != 0,
                total: o.i("total").unwrap_or(0),
                used: o.i("used").unwrap_or(0),
                avail: o.i("avail").unwrap_or(0),
            })
        })
        .collect();
    l.sort_by(|a, b| a.id.cmp(&b.id));
    l
}

/// Every storage on `node`, enabled or not.
pub async fn list(pve: &Pve, node: &str) -> Result<Vec<StorageInfo>, PveError> {
    Ok(parse_storages(node, &pve.get(&format!("/nodes/{}/storage", seg(node))).await?))
}

pub async fn content(pve: &Pve, node: &str, storage: &str) -> Result<Vec<ContentItem>, PveError> {
    let v = pve.get(&format!("/nodes/{}/storage/{}/content", seg(node), seg(storage))).await?;
    Ok(v.items()
        .iter()
        .filter_map(|o| {
            Some(ContentItem {
                volid: o.s("volid")?,
                content: o.s("content").unwrap_or_default(),
                ctime: o.i("ctime").unwrap_or(0),
                size: o.i("size").unwrap_or(0),
                format: o.s("format").unwrap_or_default(),
                vmid: o.i("vmid").filter(|v| *v > 0),
                notes: o.s("notes").unwrap_or_default().trim().to_string(),
                protected: o.i("protected").unwrap_or(0) != 0,
                verification: o.o("verification").s("state"),
            })
        })
        .collect())
}

/// Deletes a volume (a backup here). Returns a task UPID, or None when it finished at once.
pub async fn delete(pve: &Pve, node: &str, storage: &str, volid: &str) -> Result<Option<String>, PveError> {
    let v = pve.delete(&format!("/nodes/{}/storage/{}/content/{}", seg(node), seg(storage), seg(volid)), &[]).await?;
    Ok(tasks::is_upid(&v))
}

pub async fn appliances(pve: &Pve, node: &str) -> Result<Vec<Appliance>, PveError> {
    let v = pve.get(&format!("/nodes/{}/aplinfo", seg(node))).await?;
    let mut l: Vec<Appliance> = v
        .items()
        .iter()
        .filter_map(|o| {
            Some(Appliance {
                template: o.s("template")?,
                section: o.s("section").unwrap_or_default(),
                os: o.s("os").unwrap_or_default(),
                version: o.s("version").unwrap_or_default(),
                headline: o.s("headline").unwrap_or_default(),
            })
        })
        .collect();
    l.sort_by(|a, b| a.section.cmp(&b.section).then(a.template.cmp(&b.template)));
    Ok(l)
}

/// Downloads a container template to `storage`. Returns the task UPID.
pub async fn download_template(pve: &Pve, node: &str, storage: &str, template: &str) -> Result<Option<String>, PveError> {
    let v = pve.post(&format!("/nodes/{}/aplinfo", seg(node)), form(&[("storage", storage), ("template", template)])).await?;
    Ok(tasks::is_upid(&v))
}

/// What Proxmox accepts as an OCI image reference (pve-storage's own pattern): an optional registry
/// host (with port), the repository path and a required tag.
pub fn is_oci_reference(s: &str) -> bool {
    let Some((path, tag)) = s.rsplit_once(':') else { return false };
    // The tag: a word character, then up to 127 of [\w.-].
    let mut tc = tag.chars();
    match tc.next() {
        Some(c) if c.is_ascii_alphanumeric() || c == '_' => {}
        _ => return false,
    }
    if tag.len() > 128 || !tc.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-') {
        return false;
    }
    if path.is_empty() {
        return false;
    }
    let mut parts: Vec<&str> = path.split('/').collect();
    // A first part with a dot or a port is a registry host.
    if parts.len() > 1 {
        let first = parts[0];
        let (host, port) = match first.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (first, None),
        };
        let host_ok = !host.is_empty()
            && host.split('.').all(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && !l.starts_with('-') && !l.ends_with('-'));
        let port_ok = port.is_none_or(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
        if host_ok && port_ok && (first.contains('.') || port.is_some() || first.chars().any(|c| c.is_ascii_uppercase())) {
            parts.remove(0);
        }
    }
    // Repository components: [a-z\d]+ joined by ., _, __ or dashes.
    parts.iter().all(|c| {
        if c.is_empty() {
            return false;
        }
        let b = c.as_bytes();
        let alnum = |x: u8| x.is_ascii_lowercase() || x.is_ascii_digit();
        if !alnum(b[0]) || !alnum(b[b.len() - 1]) {
            return false;
        }
        let mut i = 0;
        while i < b.len() {
            if alnum(b[i]) {
                i += 1;
                continue;
            }
            // A separator run: ".", "_", "__" or any number of "-".
            let start = i;
            while i < b.len() && !alnum(b[i]) {
                i += 1;
            }
            let sep = &c[start..i];
            if !(sep == "." || sep == "_" || sep == "__" || sep.chars().all(|x| x == '-')) {
                return false;
            }
        }
        true
    })
}

/// OCI images for containers came with Proxmox VE 9.1.
pub fn supports_oci(version: &str) -> bool {
    let mut it = version.split(['.', '-']);
    let Some(major) = it.next().and_then(|x| x.parse::<u32>().ok()) else { return false };
    let minor = it.next().and_then(|x| x.parse::<u32>().ok()).unwrap_or(0);
    major > 9 || (major == 9 && minor >= 1)
}

/// Pulls an OCI image into `storage` (POST …/oci-registry-pull). Returns the task's UPID.
pub async fn pull_oci_image(pve: &Pve, node: &str, storage: &str, reference: &str, filename: Option<&str>) -> Result<Option<String>, PveError> {
    let mut f = form(&[("reference", reference.trim())]);
    if let Some(n) = filename.map(str::trim).filter(|n| !n.is_empty()) {
        f.push(("filename".into(), n.into()));
    }
    let v = pve.post(&format!("/nodes/{}/storage/{}/oci-registry-pull", seg(node), seg(storage)), f).await?;
    Ok(tasks::is_upid(&v))
}

// ---------------------------------------------------------------- ISO upload

/// Proxmox only takes names ending in .iso or .img (and no slashes).
pub fn is_iso_name(name: &str) -> bool {
    let n = name.trim().to_lowercase();
    !n.contains('/') && (n.ends_with(".iso") || n.ends_with(".img")) && n.len() > 4
}

/// Uploads the file at `path` as `file_name` (content=iso, as the web UI sends it) and returns the
/// task Proxmox starts afterwards. `sent` counts the bytes read from the file. Dropping the future
/// closes the connection, so Proxmox never gets a whole file and stores nothing.
pub async fn upload_iso(pve: &Pve, node: &str, storage: &str, path: std::path::PathBuf, file_name: &str, sent: Arc<AtomicU64>) -> Result<Option<String>, PveError> {
    let file = tokio::fs::File::open(&path).await.map_err(|_| PveError::Unreachable("file".into()))?;
    let len = file.metadata().await.map(|m| m.len()).unwrap_or(0);
    let read = sent.clone();
    let stream = futures_util::stream::unfold((file, sent), |(mut f, sent)| async move {
        use tokio::io::AsyncReadExt;
        let mut buf = vec![0u8; 256 * 1024];
        match f.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                sent.fetch_add(n as u64, Ordering::Relaxed);
                Some((Ok::<_, std::io::Error>(buf), (f, sent)))
            }
            Err(e) => Some((Err(e), (f, sent))),
        }
    });
    let part = reqwest::multipart::Part::stream_with_length(reqwest::Body::wrap_stream(stream), len).file_name(file_name.trim().to_string()).mime_str("application/octet-stream").map_err(|_| PveError::Unreachable("mime".into()))?;
    let f = reqwest::multipart::Form::new().text("content", "iso").part("filename", part);
    let v = pve.post_multipart(&format!("/nodes/{}/storage/{}/upload", seg(node), seg(storage)), f).await;
    // Broken off before the end of the file, Proxmox stores nothing: that one simply failed.
    let v = v.map_err(|e| if matches!(e, PveError::NoAnswer) && read.load(Ordering::Relaxed) < len { PveError::Unreachable("io".into()) } else { e })?;
    Ok(tasks::is_upid(&v))
}

// ---------------------------------------------------------------- disks

/// A physical disk: GET /nodes/{node}/disks/list.
#[derive(Clone, Debug, Default)]
pub struct DiskInfo {
    pub devpath: String,
    /// hdd, ssd, nvme, usb, unknown.
    pub kind: String,
    pub size: i64,
    pub model: String,
    pub vendor: String,
    /// PASSED, OK, FAILED, UNKNOWN…
    pub health: String,
    /// Remaining life in percent (the web UI shows 100 minus this as "Wearout").
    pub life_left: Option<f64>,
    pub used_by: String,
}

impl DiskInfo {
    pub fn wearout_percent(&self) -> Option<i64> {
        self.life_left.map(|l| ((100.0 - l) as i64).clamp(0, 100))
    }
    pub fn healthy(&self) -> Option<bool> {
        match self.health.to_uppercase().as_str() {
            "PASSED" | "OK" => Some(true),
            "UNKNOWN" | "" => None,
            _ => Some(false),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SmartAttribute {
    pub id: String,
    pub name: String,
    pub value: String,
    pub worst: String,
    pub threshold: String,
    pub raw: String,
    pub failing: String,
}

/// GET /nodes/{node}/disks/smart: attributes (ATA) or plain text (NVMe, SAS).
#[derive(Clone, Debug, Default)]
pub struct SmartInfo {
    pub health: String,
    pub text: Option<String>,
    pub attributes: Vec<SmartAttribute>,
}

#[derive(Clone, Debug, Default)]
pub struct ZfsPool {
    pub name: String,
    pub size: i64,
    pub alloc: i64,
    pub frag: Option<i64>,
    pub dedup: Option<f64>,
    pub health: String,
}

impl ZfsPool {
    pub fn fraction(&self) -> Option<f64> {
        if self.size > 0 { Some(self.alloc as f64 / self.size as f64) } else { None }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ZfsDevice {
    pub name: String,
    pub state: String,
    pub read: i64,
    pub write: i64,
    pub cksum: i64,
    pub msg: String,
    pub depth: usize,
}

#[derive(Clone, Debug, Default)]
pub struct ZfsDetail {
    pub state: String,
    pub status: String,
    pub action: String,
    pub scan: String,
    pub errors: String,
    pub devices: Vec<ZfsDevice>,
}

#[derive(Clone, Debug, Default)]
pub struct VolumeGroup {
    pub name: String,
    pub size: i64,
    pub free: i64,
    pub pvs: Vec<(String, i64)>,
}

impl VolumeGroup {
    pub fn fraction(&self) -> Option<f64> {
        if self.size > 0 { Some((self.size - self.free) as f64 / self.size as f64) } else { None }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ThinPool {
    pub lv: String,
    pub vg: String,
    pub size: i64,
    pub used: i64,
    pub meta_size: i64,
    pub meta_used: i64,
}

impl ThinPool {
    pub fn fraction(&self) -> Option<f64> {
        if self.size > 0 { Some(self.used as f64 / self.size as f64) } else { None }
    }
    pub fn meta_fraction(&self) -> Option<f64> {
        if self.meta_size > 0 { Some(self.meta_used as f64 / self.meta_size as f64) } else { None }
    }
}

pub async fn disks(pve: &Pve, node: &str) -> Result<Vec<DiskInfo>, PveError> {
    let v = pve.get(&format!("/nodes/{}/disks/list", seg(node))).await?;
    let mut l: Vec<DiskInfo> = v
        .items()
        .iter()
        .filter_map(|o| {
            Some(DiskInfo {
                devpath: o.s("devpath")?,
                kind: o.s("type").unwrap_or_default(),
                size: o.i("size").unwrap_or(0),
                model: o.s("model").unwrap_or_default().trim().to_string(),
                vendor: o.s("vendor").unwrap_or_default().trim().to_string(),
                health: o.s("health").unwrap_or_default(),
                // "N/A" when unknown.
                life_left: o.f("wearout"),
                used_by: o.s("used").unwrap_or_default(),
            })
        })
        .collect();
    l.sort_by(|a, b| a.devpath.cmp(&b.devpath));
    Ok(l)
}

pub async fn smart(pve: &Pve, node: &str, devpath: &str) -> Result<SmartInfo, PveError> {
    let o = pve.get_q(&format!("/nodes/{}/disks/smart", seg(node)), &[("disk", devpath)]).await?;
    let attributes: Vec<SmartAttribute> = o
        .a("attributes")
        .iter()
        .map(|a| SmartAttribute {
            id: a.s("id").unwrap_or_default(),
            name: a.s("name").unwrap_or_default(),
            value: a.s("value").unwrap_or_default(),
            worst: a.s("worst").unwrap_or_default(),
            threshold: a.s("threshold").unwrap_or_default(),
            raw: a.s("raw").unwrap_or_default(),
            failing: a.s("fail").unwrap_or_default(),
        })
        .collect();
    let text = o.s("text").filter(|_| o.s("type").as_deref() == Some("text") || attributes.is_empty());
    Ok(SmartInfo { health: o.s("health").unwrap_or_default(), text, attributes })
}

pub async fn zfs_pools(pve: &Pve, node: &str) -> Result<Vec<ZfsPool>, PveError> {
    let v = pve.get(&format!("/nodes/{}/disks/zfs", seg(node))).await?;
    let mut l: Vec<ZfsPool> = v
        .items()
        .iter()
        .filter_map(|o| {
            Some(ZfsPool {
                name: o.s("name")?,
                size: o.i("size").unwrap_or(0),
                alloc: o.i("alloc").unwrap_or(0),
                frag: o.i("frag"),
                dedup: o.f("dedup"),
                health: o.s("health").unwrap_or_default(),
            })
        })
        .collect();
    l.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(l)
}

pub async fn zfs_detail(pve: &Pve, node: &str, name: &str) -> Result<ZfsDetail, PveError> {
    let o = pve.get(&format!("/nodes/{}/disks/zfs/{}", seg(node), seg(name))).await?;
    let mut devices = vec![];
    fn walk(list: &[Value], depth: usize, out: &mut Vec<ZfsDevice>) {
        for d in list {
            out.push(ZfsDevice {
                name: d.s("name").unwrap_or_default(),
                state: d.s("state").unwrap_or_default(),
                read: d.i("read").unwrap_or(0),
                write: d.i("write").unwrap_or(0),
                cksum: d.i("cksum").unwrap_or(0),
                msg: d.s("msg").unwrap_or_default().trim().to_string(),
                depth,
            });
            walk(d.a("children"), depth + 1, out);
        }
    }
    walk(o.a("children"), 0, &mut devices);
    let tr = |k: &str| o.s(k).unwrap_or_default().trim().to_string();
    Ok(ZfsDetail { state: tr("state"), status: tr("status"), action: tr("action"), scan: tr("scan"), errors: tr("errors"), devices })
}

pub async fn volume_groups(pve: &Pve, node: &str) -> Result<Vec<VolumeGroup>, PveError> {
    let root = pve.get(&format!("/nodes/{}/disks/lvm", seg(node))).await?;
    let mut l: Vec<VolumeGroup> = root
        .a("children")
        .iter()
        .filter_map(|vg| {
            Some(VolumeGroup {
                name: vg.s("name")?,
                size: vg.i("size").unwrap_or(0),
                free: vg.i("free").unwrap_or(0),
                pvs: vg.a("children").iter().filter_map(|pv| Some((pv.s("name")?, pv.i("size").unwrap_or(0)))).collect(),
            })
        })
        .collect();
    l.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(l)
}

pub async fn thin_pools(pve: &Pve, node: &str) -> Result<Vec<ThinPool>, PveError> {
    let v = pve.get(&format!("/nodes/{}/disks/lvmthin", seg(node))).await?;
    let mut l: Vec<ThinPool> = v
        .items()
        .iter()
        .filter_map(|o| {
            Some(ThinPool {
                lv: o.s("lv")?,
                vg: o.s("vg").unwrap_or_default(),
                size: o.i("lv_size").unwrap_or(0),
                used: o.i("used").unwrap_or(0),
                meta_size: o.i("metadata_size").unwrap_or(0),
                meta_used: o.i("metadata_used").unwrap_or(0),
            })
        })
        .collect();
    l.sort_by(|a, b| a.vg.cmp(&b.vg).then(a.lv.cmp(&b.lv)));
    Ok(l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oci_references() {
        for ok in ["docker.io/library/debian:13", "ghcr.io/home-assistant/home-assistant:stable", "debian:13", "localhost:5000/app:1.2", "my_repo/app__x:v1-rc.2"] {
            assert!(is_oci_reference(ok), "{ok}");
        }
        for bad in ["debian", "Docker.io/x", "docker.io/library/Debian:13", "docker.io/library/debian:", "a:-tag", "/x:1"] {
            assert!(!is_oci_reference(bad), "{bad}");
        }
    }

    #[test]
    fn iso_names() {
        assert!(is_iso_name("debian.iso"));
        assert!(is_iso_name("X.IMG"));
        assert!(!is_iso_name("a/b.iso"));
        assert!(!is_iso_name("file.qcow2"));
    }
}
