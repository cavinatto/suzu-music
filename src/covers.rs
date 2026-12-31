//! Album covers: downloads only the ones on screen and keeps the latest in memory.
//! Spotify asks for album covers uncropped, with nothing on top and 4 px corners. They are
//! already square; cropping only changes playlist and artist photos in other shapes.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

use image::{ImageFormat, imageops::FilterType};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer, Weak};

use crate::{MainWindow, api};

const LIMIT: usize = 400;
/// Bytes of pixels. One cover in full screen takes 1.5 MB, as much as 200 of the small ones.
const MEMORY: usize = 24 << 20;
/// Before asking again for a cover that failed.
const RETRY: Duration = Duration::from_secs(30);

type Pixels = SharedPixelBuffer<Rgba8Pixel>;
/// Address, side and corner radius, in screen pixels.
type Key = (String, u32, u32);

/// Covers to download. The last ones requested are on screen now, so they go first.
#[derive(Default)]
struct Queue(Mutex<Vec<Key>>, Condvar);

/// The files of a few large covers, downloaded before anybody opens them. `None` until it arrives.
type Kept = Mutex<Vec<(String, Option<Arc<Vec<u8>>>)>>;

#[derive(Default)]
struct Slot {
    /// `None` while downloading, or if the cover failed.
    image: Option<Image>,
    failed: Option<Instant>,
}

struct Covers {
    ask: Arc<Queue>,
    kept: Arc<Kept>,
    ready: HashMap<Key, Slot>,
    /// The last ones used at the end.
    sort: VecDeque<Key>,
}

impl Covers {
    /// Lets go of the ones not seen for longest.
    fn trim(&mut self) {
        let bytes = |s: &Slot| s.image.as_ref().map_or(0, |i| (i.size().width * i.size().height * 4) as usize);
        let mut total: usize = self.ready.values().map(bytes).sum();
        while (total > MEMORY || self.sort.len() > LIMIT) && self.sort.len() > 1 && let Some(oldest) = self.sort.pop_front() {
            total -= self.ready.remove(&oldest).map_or(0, |s| bytes(&s));
        }
    }

    fn touch(&mut self, key: &Key) {
        if let Some(i) = self.sort.iter().rposition(|k| k == key) && let Some(k) = self.sort.remove(i) {
            self.sort.push_back(k);
        }
    }
}

thread_local! {
    static COVERS: RefCell<Option<Covers>> = const { RefCell::new(None) };
}

/// `accepts` says which addresses may be downloaded.
pub fn start(window: Weak<MainWindow>, accepts: fn(&str) -> bool) {
    let (ask, kept) = (Arc::<Queue>::default(), Arc::<Kept>::default());
    for _ in 0..8 {
        let (requests, kept, window) = (ask.clone(), kept.clone(), window.clone());
        std::thread::spawn(move || download(&requests, &kept, &window, accepts));
    }
    COVERS.set(Some(Covers { ask, kept, ready: HashMap::new(), sort: VecDeque::new() }));
}

/// Downloads these files now, and forgets the ones asked for before. They are only opened when they show up on screen.
pub fn keep(urls: &[&str]) {
    COVERS.with_borrow(|covers| {
        let Some(c) = covers else { return };
        let mut kept = c.kept.lock().unwrap();
        if kept.iter().map(|(u, _)| u.as_str()).eq(urls.iter().copied()) {
            return;
        }
        let fresh = urls.iter().map(|url| (url.to_string(), kept.iter().find(|(u, _)| u == url).and_then(|(_, file)| file.clone()))).collect();
        *kept = fresh;
        // The first one is the most urgent, and the queue starts from the end.
        for (url, _) in kept.iter().rev().filter(|(_, file)| file.is_none()) {
            c.ask.0.lock().unwrap().push((url.clone(), 0, 0));
            c.ask.1.notify_one();
        }
    });
}

/// Returns the cover, or an empty image until it arrives.
/// `side` and `radius` (of the corners) come without the screen scale.
pub fn get_cover(url: &str, side: f32, radius: f32, scale: f32) -> Image {
    let key = (url.to_string(), (side * scale).round() as u32, (radius * scale).round() as u32);
    COVERS.with_borrow_mut(|covers| {
        let Some(c) = covers.as_mut().filter(|_| !url.is_empty() && key.1 > 0) else { return Image::default() };
        // The same picture in another size fills in until this one arrives, but never a round one for a square.
        let round = |k: &Key| k.2 * 2 >= k.1;
        // Stretched more than this, a small one only looks broken.
        let close = |k: &Key| k.1 * 5 >= key.1;
        let other_size = || c.ready.iter().filter(|(k, _)| k.0 == key.0 && round(k) == round(&key) && close(k))
            .filter_map(|(k, s)| Some((k.1, s.image.clone()?))).max_by_key(|(side, _)| *side).map(|(_, image)| image).unwrap_or_default();
        let found = c.ready.get(&key).map(|s| (s.image.clone(), s.failed));
        let meanwhile = match found {
            Some((Some(image), _)) => {
                c.touch(&key);
                return image;
            }
            Some((None, failed)) if failed.is_none_or(|when| when.elapsed() < RETRY) => return other_size(),
            _ => other_size(),
        };
        if c.ready.insert(key.clone(), Slot::default()).is_none() {
            c.sort.push_back(key.clone());
        }
        c.trim();
        c.ask.0.lock().unwrap().push(key);
        c.ask.1.notify_one();
        meanwhile
    })
}

/// The cover's strongest colour, dark enough for white letters. `None` until the cover arrives.
pub fn tone(url: &str) -> Option<[u8; 3]> {
    COVERS.with_borrow(|covers| {
        let ready = covers.as_ref()?.ready.iter().filter(|(k, _)| k.0 == url);
        // The smallest one says the same with less work.
        let image = ready.filter_map(|(k, s)| Some((k.1, s.image.as_ref()?))).min_by_key(|(side, _)| *side)?.1;
        Some(strongest(image.to_rgba8()?.as_slice()))
    })
}

fn strongest(pixels: &[Rgba8Pixel]) -> [u8; 3] {
    // Votes and the sum of each colour, for twelve hues. Vivid pixels count more.
    let mut hues = [[0.0_f32; 4]; 12];
    for p in pixels.iter().filter(|p| p.a == 255) {
        let [r, g, b] = [p.r, p.g, p.b].map(f32::from);
        let (high, low) = (r.max(g).max(b), r.min(g).min(b));
        let range = high - low;
        let hue = if range == 0.0 { 0.0 } else if high == r { (g - b) / range } else if high == g { (b - r) / range + 2.0 } else { (r - g) / range + 4.0 };
        let vote = range + 1.0;
        for (sum, value) in hues[(hue.rem_euclid(6.0) * 2.0) as usize % 12].iter_mut().zip([vote, r * vote, g * vote, b * vote]) {
            *sum += value;
        }
    }
    let best = hues.into_iter().max_by(|a, b| a[0].total_cmp(&b[0])).unwrap_or_default();
    let color = [best[1], best[2], best[3]].map(|sum| sum / best[0].max(1.0));
    // The same light for every cover, so the letters read the same.
    let light = 0.299 * color[0] + 0.587 * color[1] + 0.114 * color[2];
    let gray = color.map(|c| c * 62.0 / light.max(1.0));
    // Strong colours get closer to gray, or they would shine behind the text.
    gray.map(|c| (62.0 + (c - 62.0) * 0.75).clamp(0.0, 120.0) as u8)
}

fn download(requests: &Queue, kept: &Kept, window: &Weak<MainWindow>, accepts: fn(&str) -> bool) -> ! {
    let http = api::connection();
    loop {
        let Some(key) = requests.1.wait_while(requests.0.lock().unwrap(), |f| f.is_empty()).unwrap().pop() else { continue };
        let here = kept.lock().unwrap().iter().find(|(url, _)| *url == key.0).and_then(|(_, file)| file.clone());
        let file = here.or_else(|| Some(&key.0).filter(|url| accepts(url))
            .and_then(|url| http.get(url).call().ok())
            .filter(|r| r.status() == 200)
            .and_then(|mut r| r.body_mut().with_config().limit(5_000_000).read_to_vec().ok())
            .map(Arc::new));
        // Without a size, it is only to be kept.
        if key.1 == 0 {
            if let Some((_, place)) = kept.lock().unwrap().iter_mut().find(|(url, _)| *url == key.0) {
                *place = file;
            }
            continue;
        }
        let pixels = file.and_then(|bytes| prepare(&bytes, key.1, key.2));
        let _ = window.upgrade_in_event_loop(move |j| {
            let arrived = pixels.is_some();
            COVERS.with_borrow_mut(|c| if let Some(c) = c {
                if let Some(slot) = c.ready.get_mut(&key) {
                    match pixels {
                        Some(pixels) => slot.image = Some(Image::from_rgba8(pixels)),
                        None => slot.failed = Some(Instant::now()),
                    }
                }
                c.trim();
            });
            if !arrived {
                return;
            }
            j.set_covers_received(j.get_covers_received().wrapping_add(1));
        });
    }
}

/// Makes the image square, at the exact size on screen, with round corners.
fn prepare(bytes: &[u8], side: u32, radius: u32) -> Option<Pixels> {
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(2000), Some(2000));
    reader.limits(limits);
    let mut img = reader.decode().ok()?.resize_to_fill(side, side, FilterType::Triangle).to_rgba8();
    let (width_px, height_px) = img.dimensions();
    let radius = radius as f32;
    for (x, y, p) in img.enumerate_pixels_mut() {
        let outside = |v: u32, end: u32| (radius - (v as f32 + 0.5).min(end as f32 - v as f32 - 0.5)).max(0.0);
        let distance = outside(x, width_px).hypot(outside(y, height_px));
        p[3] = ((radius - distance + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
    }
    Some(Pixels::clone_from_slice(img.as_raw(), width_px, height_px))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(width_px: u32, height_px: u32) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(vec![]);
        image::RgbImage::from_pixel(width_px, height_px, image::Rgb([200, 0, 0])).write_to(&mut bytes, ImageFormat::Jpeg).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn large_covers_push_out_the_oldest() {
        let mut c = Covers { ask: Arc::default(), kept: Arc::default(), ready: HashMap::new(), sort: VecDeque::new() };
        let mut add = |c: &mut Covers, name: &str, side: u32| {
            let key = (name.to_string(), side, 4);
            c.ready.insert(key.clone(), Slot { image: Some(Image::from_rgba8(Pixels::new(side, side))), failed: None });
            c.sort.push_back(key.clone());
            c.trim();
            key
        };
        let small = add(&mut c, "small", 44);
        let first = add(&mut c, "0", 1000);
        for n in 1..6 {
            add(&mut c, &n.to_string(), 1000);
            c.touch(&small);
        }
        assert_eq!(c.ready.len(), 7);
        add(&mut c, "6", 1000);
        assert!(c.ready.contains_key(&small) && !c.ready.contains_key(&first));
        assert_eq!((c.ready.len(), c.sort.len()), (7, 7));
    }

    #[test]
    fn the_tone_is_vivid_and_dark() {
        let of = |colors: &[([u8; 3], usize)]| strongest(&colors.iter().flat_map(|([r, g, b], n)| vec![Rgba8Pixel::new(*r, *g, *b, 255); *n]).collect::<Vec<_>>());
        // A little red says more than a lot of gray.
        let [r, g, b] = of(&[([200, 200, 200], 900), ([220, 30, 40], 100)]);
        assert!(r > g + 40 && r > b + 40 && r <= 120, "{r} {g} {b}");
        for color in [[255, 255, 255], [0, 0, 0], [255, 240, 0], [0, 40, 255]] {
            let light = |[r, g, b]: [u8; 3]| 0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b);
            assert!(light(of(&[(color, 10)])) < 70.0, "{color:?}");
        }
        assert_eq!(strongest(&[]), of(&[([0, 0, 0], 1)]));
    }

    #[test]
    fn always_square_with_round_corners() {
        let p = prepare(&jpeg(300, 300), 40, 4).unwrap();
        assert_eq!((p.width(), p.height()), (40, 40));
        let alpha = |x: usize, y: usize| p.as_slice()[y * 40 + x].a;
        assert_eq!((alpha(0, 0), alpha(39, 39), alpha(20, 0), alpha(20, 20)), (0, 0, 255, 255));
        let p = prepare(&jpeg(400, 200), 40, 4).unwrap();
        assert_eq!((p.width(), p.height()), (40, 40));
        assert!(prepare(b"this is not a jpeg", 40, 4).is_none());
    }
}
