use async_channel::{Receiver, Sender};
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use std::{cell::RefCell, collections::HashMap, path::PathBuf, rc::Rc, sync::Arc};

pub struct Loaded {
    pub path: PathBuf,
    pub image: Option<Arc<RenderImage>>,
}

/// Extract only visible icons on a worker; keep a bounded in-memory cache.
/// Cloned handles share both loaded images and requests already in flight.
#[derive(Clone)]
pub struct Icons {
    sender: Sender<PathBuf>,
    cache: Rc<RefCell<Cache>>,
}

#[derive(Default)]
struct Cache {
    images: HashMap<PathBuf, Slot>,
    clock: u64,
}

struct Slot {
    image: Option<Arc<RenderImage>>,
    last_used: u64,
}

impl Icons {
    /// Preview and deterministic GPUI fixtures must never query real bundles.
    pub fn offline() -> Self {
        Self {
            sender: async_channel::bounded(1).0,
            cache: Rc::default(),
        }
    }

    pub fn new() -> (Self, Receiver<Loaded>) {
        let (sender, requests) = async_channel::bounded::<PathBuf>(64);
        let (results, receiver) = async_channel::bounded(32);
        std::thread::Builder::new()
            .name("starter-icons".into())
            .spawn(move || {
                while let Ok(path) = requests.recv_blocking() {
                    let image = objc2::rc::autoreleasepool(|_| load(&path));
                    if results.send_blocking(Loaded { path, image }).is_err() {
                        break;
                    }
                }
            })
            .expect("Cannot start the icon worker");
        (
            Self {
                sender,
                cache: Rc::default(),
            },
            receiver,
        )
    }

    pub fn get(&mut self, path: &PathBuf) -> Option<Arc<RenderImage>> {
        // Hits dominate redraws. A timestamp avoids a linear search in a
        // second queue, moving its entries and cloning a path on every hit.
        let Cache { images, clock } = &mut *self.cache.borrow_mut();
        *clock = clock.wrapping_add(1);
        if let Some(slot) = images.get_mut(path) {
            slot.last_used = *clock;
            return slot.image.clone();
        }
        if self.sender.try_send(path.clone()).is_ok() {
            images.insert(
                path.clone(),
                Slot {
                    image: None,
                    last_used: *clock,
                },
            );
        }
        None
    }

    pub fn insert(&mut self, loaded: Loaded) {
        let Cache { images, clock } = &mut *self.cache.borrow_mut();
        let slot = images.entry(loaded.path).or_insert_with(|| {
            *clock = clock.wrapping_add(1);
            Slot {
                image: None,
                last_used: *clock,
            }
        });
        // Completion order must not change the order of user requests.
        slot.image = loaded.image;
    }

    /// Return evicted images so the window can also free their GPU sprites.
    /// Partition only when over budget. Relative ages survive a clock wrap.
    pub fn trim(&mut self, visible: bool) -> Vec<Arc<RenderImage>> {
        let limit = if visible { 192 } else { 64 };
        let Cache { images, clock } = &mut *self.cache.borrow_mut();
        if images.len() <= limit {
            return Vec::new();
        }
        let age = |slot: &Slot| clock.wrapping_sub(slot.last_used);
        let mut ages: Vec<_> = images.values().map(age).collect();
        let cutoff = *ages.select_nth_unstable(limit).1;
        images
            .extract_if(|_, slot| age(slot) >= cutoff)
            .filter_map(|(_, slot)| slot.image)
            .collect()
    }
}

fn load(path: &PathBuf) -> Option<Arc<RenderImage>> {
    let mut icon = file_icon_provider::get_file_icon(path, 64).ok()?;
    // GPUI's RenderImage stores BGRA; the OS adapter exposes RGBA.
    for pixel in icon.pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let bitmap = RgbaImage::from_raw(icon.width, icon.height, icon.pixels)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(bitmap)])))
}

#[cfg(test)]
mod tests {
    use super::*;

    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]
        #[test]
        fn shared_cache_matches_request_order_and_retries_a_full_queue(
            requests in prop::collection::vec(0u16..240, 140..360),
            capacity in 1usize..10, start in prop_oneof![Just(u64::MAX - 16), any::<u64>()]
        ) {
            let (sender, inbox) = async_channel::bounded(capacity);
            let mut icons = Icons {
                sender,
                cache: Rc::default(),
            };
            icons.cache.borrow_mut().clock = start;
            let mut peer = icons.clone();
            let mut recent = Vec::new();
            let mut pending = Vec::new();
            for (n, id) in requests.into_iter().enumerate() {
                let path = PathBuf::from(id.to_string());
                let cached = recent.contains(&path);
                if !cached && pending.len() < capacity {
                    pending.push(path.clone());
                }
                if cached || pending.contains(&path) {
                    recent.retain(|p| p != &path);
                    recent.push(path.clone());
                }
                icons.get(&path);
                peer.get(&path);
                prop_assert_eq!(inbox.len(), pending.len());
                if n % 11 == 10 {
                    for p in pending.drain(..) {
                        prop_assert_eq!(inbox.try_recv().unwrap(), p.clone());
                        peer.insert(Loaded {
                            path: p,
                            image: None,
                        });
                    }
                    let visible = n < 200;
                    icons.trim(visible);
                    let excess = recent.len().saturating_sub(if visible { 192 } else { 64 });
                    recent.drain(..excess);
                    let cache = icons.cache.borrow();
                    prop_assert_eq!(cache.images.len(), recent.len());
                    prop_assert!(recent.iter().all(|p| cache.images.contains_key(p)));
                }
            }
        }
    }

    #[test]
    fn hiding_releases_cold_icons_but_retains_recent_hits() {
        let mut icons = Icons::offline();
        for i in 0..200 {
            icons.insert(Loaded {
                path: PathBuf::from(i.to_string()),
                image: Some(Arc::new(RenderImage::new(vec![Frame::new(
                    RgbaImage::new(1, 1),
                )]))),
            });
        }
        assert!(icons.get(&PathBuf::from("0")).is_some());
        assert_eq!(icons.trim(true).len(), 8);
        assert_eq!(icons.trim(false).len(), 128);
        assert!(icons.get(&PathBuf::from("0")).is_some());
        assert_eq!(icons.cache.borrow().images.len(), 64);
    }

    #[test]
    fn shared_handles_reuse_in_flight_requests_loaded_images_and_failed_results() {
        let (sender, requests) = async_channel::bounded(4);
        let mut launcher = Icons {
            sender,
            cache: Rc::default(),
        };
        let mut panel = launcher.clone();
        let path = PathBuf::from("/Applications/Test.app");
        assert!(launcher.get(&path).is_none());
        assert!(panel.get(&path).is_none());
        assert_eq!(requests.try_recv().unwrap(), path);
        assert!(requests.is_empty());

        let image = Arc::new(RenderImage::new(vec![Frame::new(RgbaImage::new(1, 1))]));
        launcher.insert(Loaded {
            path: path.clone(),
            image: Some(image.clone()),
        });
        assert!(Arc::ptr_eq(&panel.get(&path).unwrap(), &image));
        assert!(requests.is_empty());

        launcher.insert(Loaded {
            path: path.clone(),
            image: None,
        });
        assert!(panel.get(&path).is_none());
        assert!(requests.is_empty());
    }
}
