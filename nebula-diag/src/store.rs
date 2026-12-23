//! Where a board keeps its diagnoses: two slots of flash, so that the last
//! whole diagnosis stays until the next one is over.
//!
//! A slot is [`SLOT_PAGES`] pages of [`PAGE`] bytes: the first names the
//! diagnosis, then one page a point as it is measured, then one that says it
//! went to its end. A page is programmed once, after its slot's erasure.
//! Each holds, little-endian:
//!
//! | Bytes   | Field                                    |
//! |---------|------------------------------------------|
//! | 0-3     | `"NBDG"`                                 |
//! | 4       | the format's version                     |
//! | 5       | what the page is: 0 head, 1 point, 2 end |
//! | 6-9     | the diagnosis's number                   |
//! | 10-251  | the point, in postcard                   |
//! | 252-255 | CRC-32 of the bytes before               |

use heapless::Vec;
use nebula_hicd::Point;

use crate::MAX_POINTS;

pub const PAGE: usize = 256;
pub const SLOTS: u8 = 2;
/// Two sectors of 4 KiB: the head, [`MAX_POINTS`] points, the end.
pub const SLOT_PAGES: u8 = 32;
const _: () = assert!(MAX_POINTS + 2 <= SLOT_PAGES as usize);

const MAGIC: [u8; 4] = *b"NBDG";
const VERSION: u8 = 1;
const HEAD: u8 = 0;
const POINT: u8 = 1;
const END: u8 = 2;
const BODY: core::ops::Range<usize> = 10..252;

/// The board's flash, as far as the diagnoses go.
pub trait Flash {
    type Error;

    fn read(&mut self, slot: u8, page: u8, buf: &mut [u8; PAGE]) -> Result<(), Self::Error>;
    fn program(&mut self, slot: u8, page: u8, data: &[u8; PAGE]) -> Result<(), Self::Error>;
    /// Erases the whole slot.
    fn erase(&mut self, slot: u8) -> Result<(), Self::Error>;
}

/// CRC-32 (IEEE 802.3).
fn crc32(data: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn encode(kind: u8, run: u32, point: Option<&Point>) -> [u8; PAGE] {
    let mut page = [0u8; PAGE];
    page[..4].copy_from_slice(&MAGIC);
    page[4] = VERSION;
    page[5] = kind;
    page[6..10].copy_from_slice(&run.to_le_bytes());
    if let Some(p) = point {
        // a point takes some 30 bytes of the 242
        let _ = postcard::to_slice(p, &mut page[BODY]);
    }
    let crc = crc32(&page[..252]);
    page[252..].copy_from_slice(&crc.to_le_bytes());
    page
}

/// The page's kind and its diagnosis's number.
fn decode(page: &[u8; PAGE]) -> Option<(u8, u32)> {
    let crc = u32::from_le_bytes(page[252..].try_into().ok()?);
    if page[..4] != MAGIC || page[4] != VERSION || crc32(&page[..252]) != crc {
        return None;
    }
    Some((page[5], u32::from_le_bytes(page[6..10].try_into().ok()?)))
}

/// A diagnosis read back.
#[derive(Debug, Clone, PartialEq)]
pub struct Stored {
    /// The board's diagnoses are numbered from 1.
    pub run: u32,
    /// It went to its end.
    pub whole: bool,
    pub points: Vec<Point, MAX_POINTS>,
    slot: u8,
}

fn read_slot<F: Flash>(flash: &mut F, slot: u8) -> Option<Stored> {
    let mut page = [0; PAGE];
    flash.read(slot, 0, &mut page).ok()?;
    let (HEAD, run) = decode(&page)? else {
        return None;
    };
    let mut stored = Stored {
        run,
        whole: false,
        points: Vec::new(),
        slot,
    };
    for n in 1..SLOT_PAGES {
        flash.read(slot, n, &mut page).ok()?;
        match decode(&page) {
            Some((POINT, r)) if r == run => {
                let Ok(p) = postcard::from_bytes(&page[BODY]) else {
                    break;
                };
                if stored.points.push(p).is_err() {
                    break;
                }
            }
            Some((END, r)) if r == run => {
                stored.whole = true;
                break;
            }
            _ => break,
        }
    }
    Some(stored)
}

/// The diagnosis the board goes by: the last whole one, else the last with
/// points.
pub fn load<F: Flash>(flash: &mut F) -> Option<Stored> {
    (0..SLOTS)
        .filter_map(|slot| read_slot(flash, slot))
        .filter(|s| !s.points.is_empty())
        .max_by_key(|s| (s.whole, s.run))
        .map(|mut s| {
            s.points.sort_unstable_by_key(|p| p.setting.freq_mhz);
            s
        })
}

/// A diagnosis being written.
#[derive(Debug)]
pub struct Writer {
    slot: u8,
    run: u32,
    next: u8,
}

impl Writer {
    /// Starts a diagnosis in the slot the board does not go by, whose sectors
    /// take a while to erase.
    pub fn new<F: Flash>(flash: &mut F) -> Result<Self, F::Error> {
        let slot = match load(flash) {
            Some(kept) => (kept.slot + 1) % SLOTS,
            None => 0,
        };
        let last = (0..SLOTS)
            .filter_map(|s| read_slot(flash, s))
            .map(|s| s.run)
            .max()
            .unwrap_or(0);
        let run = last.wrapping_add(1).max(1);
        flash.erase(slot)?;
        flash.program(slot, 0, &encode(HEAD, run, None))?;
        Ok(Self { slot, run, next: 1 })
    }

    pub fn run(&self) -> u32 {
        self.run
    }

    pub fn point<F: Flash>(&mut self, flash: &mut F, point: &Point) -> Result<(), F::Error> {
        self.program(flash, &encode(POINT, self.run, Some(point)))
    }

    /// The diagnosis went to its end: the board goes by it from now on.
    pub fn end<F: Flash>(mut self, flash: &mut F) -> Result<(), F::Error> {
        self.program(flash, &encode(END, self.run, None))
    }

    fn program<F: Flash>(&mut self, flash: &mut F, page: &[u8; PAGE]) -> Result<(), F::Error> {
        if self.next < SLOT_PAGES {
            flash.program(self.slot, self.next, page)?;
            self.next += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve::tests::point;

    struct Ram([[[u8; PAGE]; SLOT_PAGES as usize]; SLOTS as usize]);

    impl Ram {
        fn new() -> Self {
            Self([[[0xFF; PAGE]; SLOT_PAGES as usize]; SLOTS as usize])
        }
    }

    impl Flash for Ram {
        type Error = ();

        fn read(&mut self, slot: u8, page: u8, buf: &mut [u8; PAGE]) -> Result<(), ()> {
            *buf = self.0[slot as usize][page as usize];
            Ok(())
        }

        fn program(&mut self, slot: u8, page: u8, data: &[u8; PAGE]) -> Result<(), ()> {
            let cell = &mut self.0[slot as usize][page as usize];
            assert_eq!(cell, &[0xFF; PAGE], "programmed twice");
            *cell = *data;
            Ok(())
        }

        fn erase(&mut self, slot: u8) -> Result<(), ()> {
            self.0[slot as usize] = [[0xFF; PAGE]; SLOT_PAGES as usize];
            Ok(())
        }
    }

    fn diagnose(flash: &mut Ram, mhz: &[u16], whole: bool) -> u32 {
        let mut w = Writer::new(flash).unwrap();
        let run = w.run();
        for &f in mhz {
            let p = point(f, 1000, u32::from(f) * 100, u32::from(f) * 8);
            w.point(flash, &p).unwrap();
        }
        if whole {
            w.end(flash).unwrap();
        }
        run
    }

    fn kept(flash: &mut Ram) -> Option<(u32, bool, std::vec::Vec<u16>)> {
        let s = load(flash)?;
        let mhz = s.points.iter().map(|p| p.setting.freq_mhz).collect();
        Some((s.run, s.whole, mhz))
    }

    #[test]
    fn the_last_whole_diagnosis_is_kept() {
        let mut flash = Ram::new();
        assert_eq!(load(&mut flash), None);
        // cut short, it serves while there is no better
        assert_eq!(diagnose(&mut flash, &[100, 200], false), 1);
        assert_eq!(kept(&mut flash), Some((1, false, vec![100, 200])));
        assert_eq!(diagnose(&mut flash, &[100, 300], true), 2);
        assert_eq!(kept(&mut flash), Some((2, true, vec![100, 300])));
        // cut short, it does not replace a whole one, twice over
        assert_eq!(diagnose(&mut flash, &[150], false), 3);
        assert_eq!(diagnose(&mut flash, &[], false), 4);
        assert_eq!(kept(&mut flash), Some((2, true, vec![100, 300])));
        assert_eq!(diagnose(&mut flash, &[400], true), 5);
        assert_eq!(kept(&mut flash), Some((5, true, vec![400])));
    }

    #[test]
    fn a_page_that_does_not_check_ends_it() {
        let mut flash = Ram::new();
        diagnose(&mut flash, &[100, 200, 300], true);
        flash.0[0][2][20] ^= 1;
        assert_eq!(kept(&mut flash), Some((1, false, vec![100])));
        flash.0[0][0][0] ^= 1;
        assert_eq!(kept(&mut flash), None);
    }

    #[test]
    fn a_full_slot_reads_back() {
        let mut flash = Ram::new();
        let mhz: std::vec::Vec<u16> = (0..MAX_POINTS as u16).map(|i| 100 + 25 * i).collect();
        diagnose(&mut flash, &mhz, true);
        assert_eq!(kept(&mut flash), Some((1, true, mhz)));
    }
}
