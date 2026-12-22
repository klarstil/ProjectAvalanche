//! On-Demand Resources (ODR) for tvOS.
//!
//! The bundler stages bulk assets into ODR asset packs tagged by scene/state (`<= 64 MB` each). On
//! tvOS this module requests a pack through `NSBundleResourceRequest`, exposes the resolved resource
//! root, and wraps the concrete [`Source`] built over it so the content registry can resolve assets
//! out of the downloaded pack. The request is retained by the [`OdrSource`] and released
//! (`endAccessingResources`) when the source is dropped (scene exit).
//!
//! On platforms without ODR the FFI is a stub: [`platform::PackGuard::request`] fails, and an
//! [`OdrSource`] can only wrap an already-resolved source (`from_root`, used by tests and desktop).

use std::path::Path;

use crate::id::{ContentId, Kind};
use crate::registry::{Asset, AudioProbe, LoadError, Source};

#[cfg(target_os = "tvos")]
mod platform {
    use std::path::PathBuf;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::AnyThread;
    use objc2_foundation::{NSBundleResourceRequest, NSError, NSSet, NSString};

    /// A retained `NSBundleResourceRequest`; dropping it calls `endAccessingResources`.
    pub struct PackGuard {
        request: Retained<NSBundleResourceRequest>,
    }

    // SAFETY: `NSBundleResourceRequest` is a Foundation object that is not mutated after
    // construction (`begin` runs before the guard is shared and `endAccessingResources` runs on final
    // drop); its remaining methods are safe to call from any thread, so the guard can be held behind
    // the registry's `Send + Sync` `Source`.
    unsafe impl Send for PackGuard {}
    unsafe impl Sync for PackGuard {}

    impl PackGuard {
        /// Request `tags` (downloading if needed) and block until the resources are accessible.
        pub fn request(tags: &[&str]) -> Result<PackGuard, String> {
            if tags.is_empty() {
                return Err("an ODR request needs at least one tag".into());
            }
            let tag_objects: Vec<Retained<NSString>> = tags.iter().map(|t| NSString::from_str(t)).collect();
            let set = NSSet::from_retained_slice(&tag_objects);
            let request = NSBundleResourceRequest::initWithTags(NSBundleResourceRequest::alloc(), &set);
            // Urgent: a scene pack is needed now; the OS may still download in the background.
            request.setLoadingPriority(1.0);

            let done = Arc::new((Mutex::new(None::<Result<(), String>>), Condvar::new()));
            let signal = Arc::clone(&done);
            // SAFETY: `error` is null or a valid `NSError` for the duration of the callback; the
            // closure shares only the `Arc`, so the block is sendable.
            let block = RcBlock::new(move |error: *mut NSError| {
                let result = if error.is_null() {
                    Ok(())
                } else {
                    let message = unsafe { error.as_ref() }
                        .map(|e| e.localizedDescription().to_string())
                        .unwrap_or_else(|| "unknown ODR error".into());
                    Err(message)
                };
                let (lock, cvar) = &*signal;
                *lock.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
                cvar.notify_all();
            });
            // SAFETY: the block is sendable (it captures only an `Arc`).
            unsafe { request.beginAccessingResourcesWithCompletionHandler(&block) };

            let (lock, cvar) = &*done;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(result) = guard.take() {
                    result?;
                    break;
                }
                let (g, timeout) =
                    cvar.wait_timeout(guard, Duration::from_secs(120)).unwrap_or_else(|e| e.into_inner());
                guard = g;
                if timeout.timed_out() {
                    return Err("the ODR request timed out".into());
                }
            }
            Ok(PackGuard { request })
        }

        /// The pack's resolved resource directory (`NSBundle.resourceURL`).
        pub fn root(&self) -> Option<PathBuf> {
            self.request
                .bundle()
                .resourceURL()
                .and_then(|url| url.path())
                .map(|p| PathBuf::from(p.to_string()))
        }
    }

    impl Drop for PackGuard {
        fn drop(&mut self) {
            self.request.endAccessingResources();
        }
    }
}

#[cfg(not(target_os = "tvos"))]
mod platform {
    use std::path::PathBuf;

    /// Desktop stub: no On-Demand Resources API; an [`super::OdrSource`] can only wrap a resolved source.
    pub struct PackGuard;

    impl PackGuard {
        pub fn request(_tags: &[&str]) -> Result<PackGuard, String> {
            Err("On-Demand Resources are only available on tvOS".into())
        }

        pub fn root(&self) -> Option<PathBuf> {
            None
        }
    }
}

/// One On-Demand Resources pack: a tag set and the relative directory its inner source reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OdrPack {
    pub name: String,
    pub tags: Vec<String>,
    pub dir: String,
    pub priority: i32,
}

/// The staged ODR index (`GameData/Odr/index.tsv`): one pack per line, tab-separated
/// `name<TAB>tag,tag<TAB>dir<TAB>priority`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OdrIndex {
    pub packs: Vec<OdrPack>,
}

impl OdrIndex {
    /// Parse an ODR index; blank lines and lines starting with `#` are ignored.
    pub fn parse(text: &str) -> Result<OdrIndex, String> {
        let mut packs = Vec::new();
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            let [name, tags, dir, priority] = cols.as_slice() else {
                return Err(format!("line {}: expected 4 tab-separated columns, got {}", n + 1, cols.len()));
            };
            let tags: Vec<String> =
                tags.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
            if name.is_empty() || tags.is_empty() || dir.is_empty() {
                return Err(format!("line {}: a pack needs a name, tags and a directory", n + 1));
            }
            let priority = priority.trim().parse::<i32>().map_err(|e| format!("line {}: priority: {e}", n + 1))?;
            packs.push(OdrPack { name: name.to_string(), tags, dir: dir.to_string(), priority });
        }
        Ok(OdrIndex { packs })
    }

    /// Serialize back to the tab-separated index form.
    pub fn serialize(&self) -> String {
        let mut out = String::new();
        for p in &self.packs {
            out.push_str(&format!("{}\t{}\t{}\t{}\n", p.name, p.tags.join(","), p.dir, p.priority));
        }
        out
    }

    pub fn load(path: &Path) -> Result<OdrIndex, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
        OdrIndex::parse(&text)
    }
}

/// A content [`Source`] backed by an ODR pack.
///
/// Retains the `NSBundleResourceRequest` guard (released on drop) and forwards every [`Source`]
/// method to an inner source built over the pack's resolved root.
pub struct OdrSource {
    name: String,
    tags: Vec<String>,
    inner: Box<dyn Source>,
    guard: Option<platform::PackGuard>,
}

impl OdrSource {
    /// Request `tags` and open an inner source over the resolved pack root.
    ///
    /// `open` builds the concrete source (for example `DiscTextures::index` or `PackageSource::open`)
    /// for the root directory the OS resolved for the pack.
    pub fn request(
        name: &str,
        tags: &[&str],
        open: impl FnOnce(&Path) -> Result<Box<dyn Source>, String>,
    ) -> Result<OdrSource, String> {
        let guard = platform::PackGuard::request(tags)?;
        let root = guard.root().ok_or_else(|| "the ODR pack has no resource path".to_string())?;
        let inner = open(&root)?;
        Ok(OdrSource {
            name: name.to_string(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            inner,
            guard: Some(guard),
        })
    }

    /// Wrap an already-built inner source without an ODR request (used by tests and desktop builds).
    pub fn from_root(name: &str, tags: &[&str], inner: Box<dyn Source>) -> OdrSource {
        OdrSource {
            name: name.to_string(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            inner,
            guard: None,
        }
    }

    /// The ODR tags this source requested.
    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    /// Whether this source holds a live `NSBundleResourceRequest` (false for `from_root`).
    pub fn is_requested(&self) -> bool {
        self.guard.is_some()
    }
}

impl Source for OdrSource {
    fn name(&self) -> &str {
        &self.name
    }

    fn has(&self, id: &ContentId) -> bool {
        self.inner.has(id)
    }

    fn load(&self, id: &ContentId) -> Result<Asset, LoadError> {
        self.inner.load(id)
    }

    fn list(&self, kind: Kind) -> Vec<ContentId> {
        self.inner.list(kind)
    }

    fn patches(&self) -> Vec<ContentId> {
        self.inner.patches()
    }

    fn patch(&self, id: &ContentId) -> Result<Option<toml::Table>, LoadError> {
        self.inner.patch(id)
    }

    fn file_of(&self, id: &ContentId) -> Option<String> {
        self.inner.file_of(id)
    }

    fn model_cost(&self, id: &ContentId) -> Option<Result<crate::model::ModelCost, LoadError>> {
        self.inner.model_cost(id)
    }

    fn texture_probe(&self, id: &ContentId) -> Option<Result<crate::texture::TextureProbe, LoadError>> {
        self.inner.texture_probe(id)
    }

    fn sky_cost(&self, id: &ContentId) -> Option<Result<(crate::sky::SkyDef, crate::sky::SkyCost), LoadError>> {
        self.inner.sky_cost(id)
    }

    fn audio_probe(&self, id: &ContentId) -> Option<AudioProbe> {
        self.inner.audio_probe(id)
    }

    fn audio_file(&self, id: &ContentId, rel: &str) -> Option<Result<std::sync::Arc<[u8]>, LoadError>> {
        self.inner.audio_file(id, rel)
    }

    fn rider_entry(&self, id: &ContentId) -> Option<Result<crate::rider::RiderEntry, LoadError>> {
        self.inner.rider_entry(id)
    }

    fn rider_model_cost(
        &self,
        id: &ContentId,
    ) -> Option<Result<Option<(String, crate::model::ModelCost)>, LoadError>> {
        self.inner.rider_model_cost(id)
    }

    fn rider_model(&self, id: &ContentId) -> Option<Result<Option<std::sync::Arc<crate::model::Model>>, LoadError>> {
        self.inner.rider_model(id)
    }

    fn movie_file(&self, id: &ContentId) -> Option<Result<(std::fs::File, u64), LoadError>> {
        self.inner.movie_file(id)
    }

    fn shader_text(&self, file: &str) -> Option<Result<std::sync::Arc<str>, String>> {
        self.inner.shader_text(file)
    }

    fn ui_shader(&self) -> Option<(String, Result<std::sync::Arc<str>, String>)> {
        self.inner.ui_shader()
    }

    fn ribbon_shader(&self) -> Option<(String, Result<std::sync::Arc<str>, String>)> {
        self.inner.ribbon_shader()
    }

    fn content_signature(&self, id: &ContentId) -> Option<crate::ContentHash> {
        self.inner.content_signature(id)
    }

    fn package_root(&self) -> Option<&std::path::Path> {
        self.inner.package_root()
    }

    fn map_record(&self, id: &ContentId) -> Option<Result<crate::map::MapToml, LoadError>> {
        self.inner.map_record(id)
    }

    fn view_scripts(&self) -> bool {
        self.inner.view_scripts()
    }

    fn world_scripts(&self) -> bool {
        self.inner.world_scripts()
    }

    fn scripts_hash(&self) -> Option<Result<crate::ContentHash, String>> {
        self.inner.scripts_hash()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::MemorySource;

    #[test]
    fn an_odr_index_round_trips_and_rejects_malformed_lines() {
        let index = OdrIndex {
            packs: vec![
                OdrPack {
                    name: "fe".into(),
                    tags: vec!["fe-pack".into(), "boot".into()],
                    dir: "fe".into(),
                    priority: 5,
                },
                OdrPack { name: "movies".into(), tags: vec!["movies".into()], dir: "movies".into(), priority: 0 },
            ],
        };
        let text = index.serialize();
        assert_eq!(OdrIndex::parse(&text).unwrap(), index);
        assert_eq!(OdrIndex::parse("# comment\n\n").unwrap().packs.len(), 0);
        assert!(OdrIndex::parse("a\tb\tc").is_err());
        assert!(OdrIndex::parse("a\tb\tc\tnotanint").is_err());
    }

    #[test]
    fn an_odr_source_forwards_to_its_inner_source() {
        let id = ContentId::parse("ava:ui/odr_probe").unwrap();
        let inner = MemorySource::new("inner").with(id.clone(), Asset::Bytes([1u8, 2, 3].as_slice().into()));
        let source = OdrSource::from_root("odr:fe", &["fe-pack"], Box::new(inner));
        assert_eq!(source.name(), "odr:fe");
        assert_eq!(source.tags(), ["fe-pack".to_string()]);
        assert!(source.has(&id));
        assert_eq!(source.load(&id).unwrap().bytes(), Some(&[1u8, 2, 3][..]));
        assert!(source.list(Kind::Ui).contains(&id));
    }

    #[cfg(not(target_os = "tvos"))]
    #[test]
    fn requesting_a_pack_off_tvos_is_an_error() {
        let err = OdrSource::request("odr:fe", &["fe-pack"], |_| Ok(Box::new(MemorySource::new("inner")) as Box<dyn Source>))
            .err()
            .expect("desktop has no ODR");
        assert!(err.contains("tvOS"), "{err}");
    }
}
