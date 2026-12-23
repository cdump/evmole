use super::element::Element;
use std::{collections::BTreeMap, fmt, ops::Range, rc::Rc};

// Recent writes are cheap to find even in a long log. Switch to an index only
// after this many entries have actually been examined across reads.
const INDEX_AFTER_VISITS: usize = 65_536;

#[derive(Clone)]
pub struct LabeledVec<T> {
    pub data: Vec<u8>,
    pub label: Option<T>,
}

impl<T> LabeledVec<T> {
    // Empty overlays don't expand memory. A nonempty write can end past u32::MAX.
    fn end(&self, offset: u32) -> u64 {
        if self.data.is_empty() {
            0
        } else {
            u64::from(offset) + self.data.len() as u64
        }
    }
}

#[derive(Clone, Default)]
struct WriteIndex {
    // At each boundary, the visible write until the next boundary, or None for a gap.
    boundaries: BTreeMap<u64, Option<usize>>,
    indexed: usize,
}

impl WriteIndex {
    fn at(&self, pos: u64) -> Option<usize> {
        self.boundaries
            .range(..=pos)
            .next_back()
            .and_then(|(_, i)| *i)
    }

    fn extend<T>(&mut self, data: &[(u32, LabeledVec<T>)]) {
        for (i, (off, el)) in data.iter().enumerate().skip(self.indexed) {
            if el.data.is_empty() {
                continue;
            }
            let start = u64::from(*off);
            let end = el.end(*off);
            // Replace the covered spans and resume the previous write (or gap) at end.
            let tail = self.at(end);
            self.boundaries
                .extract_if(start + 1..end, |_, _| true)
                .for_each(drop);
            self.boundaries.insert(start, Some(i));
            self.boundaries.insert(end, tail);
        }
        self.indexed = data.len();
    }

    fn read(&self, mut pos: u64, end: u64, mut copy: impl FnMut(usize, u64, u64)) {
        let mut active = self.at(pos);
        for (&next, &write) in self.boundaries.range(pos + 1..end) {
            if let Some(i) = active {
                copy(i, pos, next);
            }
            active = write;
            pos = next;
        }
        if let Some(i) = active {
            copy(i, pos, end);
        }
    }
}

#[derive(Clone)]
pub struct Memory<T> {
    data: Vec<(u32, LabeledVec<T>)>,
    // Argument inference can resize the most recent copy before the next write.
    size_before_last: u64,
    visits: usize,
    // Forks can share the index until a read needs to include new writes.
    index: Option<Rc<WriteIndex>>,
}

#[derive(Debug, PartialEq, Eq, Clone, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MemoryChunk<T> {
    pub dst_range: Range<usize>,
    pub src_range: Range<usize>,
    pub src_label: T,
}

#[derive(Debug, PartialEq, Eq, Clone, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MemoryChunks<T> {
    pub chunks: Vec<MemoryChunk<T>>,

    // Total size of loaded memory, can be not equal to the sum of chunk sizes if some parts are loaded from zero memory.
    pub size: u32,
}

impl<T: Clone> MemoryChunks<T> {
    /// Creates a new `MemoryChunks` representing a slice of the current memory layout.
    ///
    /// This is analogous to a "load" operation on the memory layout itself,
    /// producing a new layout for a sub-region.
    #[allow(dead_code)]
    pub fn load(&self, offset: u32, size: u32) -> MemoryChunks<T> {
        let offset = offset as usize;
        let load_end = offset + size as usize;

        let chunks = self
            .chunks
            .iter()
            .filter_map(|chunk| {
                // Find the intersection between the existing chunk's destination range
                // and the requested load range.
                let intersection_start = chunk.dst_range.start.max(offset);
                let intersection_end = chunk.dst_range.end.min(load_end);

                if intersection_start < intersection_end {
                    let intersection_len = intersection_end - intersection_start;
                    let new_dst_start = intersection_start - offset;
                    let offset_in_chunk = intersection_start - chunk.dst_range.start;
                    let new_src_start = chunk.src_range.start + offset_in_chunk;

                    Some(MemoryChunk {
                        dst_range: new_dst_start..(new_dst_start + intersection_len),
                        src_range: new_src_start..(new_src_start + intersection_len),
                        src_label: chunk.src_label.clone(),
                    })
                } else {
                    None
                }
            })
            .collect();

        MemoryChunks { chunks, size }
    }
}

impl<T: fmt::Debug> fmt::Debug for Memory<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} elems:", self.data.len())?;
        for (off, val) in &self.data {
            write!(
                f,
                "\n  - {}: {} | {:?}",
                off,
                val.data
                    .iter()
                    .map(|v| format!("{v:02x}"))
                    .collect::<Vec<_>>()
                    .join(""),
                val.label
            )?;
        }
        Ok(())
    }
}

impl<T> Memory<T>
where
    T: Clone + PartialEq,
{
    pub fn new() -> Self {
        Self {
            data: Vec::new(),
            size_before_last: 0,
            visits: 0,
            index: None,
        }
    }

    fn push(&mut self, offset: u32, data: Vec<u8>, label: Option<T>) {
        self.size_before_last = self.size();
        self.data.push((offset, LabeledVec { data, label }));
    }

    pub fn store(&mut self, offset: u32, data: Vec<u8>, label: Option<T>) {
        // Zero-length EVM memory operations neither write nor expand memory.
        if data.is_empty() {
            return;
        }
        self.push(offset, data, label);
    }

    pub(crate) fn store_symbolic_empty(&mut self, offset: u32, label: T) {
        // The sampling VM may run a dynamic copy at concrete size zero while the label still
        // represents bytes present for other runtime inputs. Retain that fact as a zero-byte
        // overlay, but only through this explicit path: it contributes neither bytes nor memory
        // expansion and is not an EVM write. Argument inference finds the copy by this overlay to
        // type it as bytes: without it, 4,432 fewer of 115,720 functions in the benchmark
        // datasets got their exact arguments
        self.push(offset, Vec::new(), Some(label));
    }

    pub fn size(&self) -> u64 {
        let last_end = self.data.last().map_or(0, |(off, el)| el.end(*off));
        self.size_before_last.max(last_end)
    }

    /// Analysis may adjust the copy just made by the VM, including a symbolic empty copy.
    pub fn last_mut(&mut self, offset: u32) -> Option<&mut LabeledVec<T>> {
        let len = self.data.len();
        let (off, value) = self.data.last_mut()?;
        if *off != offset {
            return None;
        }
        // A freshly appended copy normally hasn't been indexed yet.
        if self.index.as_ref().is_some_and(|idx| idx.indexed == len) {
            self.index = None;
            self.visits = 0;
        }
        Some(value)
    }

    /// Recompute the cached prefix size as argument inference edits historical writes.
    pub fn update_nonempty(&mut self, mut update: impl FnMut(&mut LabeledVec<T>)) {
        let mut size = 0;
        for (off, el) in &mut self.data {
            self.size_before_last = size;
            if !el.data.is_empty() {
                let len = el.data.len();
                update(el);
                if len != el.data.len() && self.index.is_some() {
                    self.index = None;
                    self.visits = 0;
                }
                size = size.max(el.end(*off));
            }
        }
    }

    fn load_to(&mut self, offset: u32, size: u32, data: &mut [u8]) -> MemoryChunks<T> {
        let mut chunks: Vec<MemoryChunk<T>> = Vec::new();
        let start = u64::from(offset);
        let end = (start + u64::from(size)).min(self.size());
        let mut copy = |i: usize, pos: u64, next: u64| {
            let (off, el) = &self.data[i];
            let off = u64::from(*off);
            let dst = (pos - start) as usize;
            let src = (pos - off) as usize;
            let len = (next - pos) as usize;
            data[dst..dst + len].copy_from_slice(&el.data[src..src + len]);
            if let Some(label) = &el.label {
                if let Some(last) = chunks.last_mut()
                    && last.dst_range.end == dst
                    && last.src_range.end == src
                    && last.src_label == *label
                {
                    last.dst_range.end += len;
                    last.src_range.end += len;
                } else {
                    chunks.push(MemoryChunk {
                        dst_range: dst..dst + len,
                        src_range: src..src + len,
                        src_label: label.clone(),
                    });
                }
            }
        };
        let mut pos = start;
        while pos < end && self.visits < INDEX_AFTER_VISITS {
            // The newest write covering pos wins until it ends or a newer write starts.
            // On a miss, skip the zero-filled gap up to the nearest write.
            let mut next = end;
            let mut writes = self.data.iter().enumerate().rev();
            for (i, (off, el)) in writes.by_ref() {
                let off = u64::from(*off);
                if off > pos {
                    if !el.data.is_empty() {
                        next = next.min(off);
                    }
                    continue;
                }
                let write_end = off + el.data.len() as u64;
                if write_end > pos {
                    next = next.min(write_end);
                    copy(i, pos, next);
                    break;
                }
            }
            self.visits += self.data.len() - writes.len();
            pos = next;
        }
        if pos < end {
            let idx = self.index.get_or_insert_with(Default::default);
            if idx.indexed < self.data.len() {
                Rc::make_mut(idx).extend(&self.data);
            }
            idx.read(pos, end, copy);
        }
        MemoryChunks { chunks, size }
    }

    pub fn load(&mut self, offset: u32, size: u32) -> (Vec<u8>, MemoryChunks<T>) {
        let mut data = vec![0; size as usize];
        let chunks = self.load_to(offset, size, &mut data);
        (data, chunks)
    }
    pub fn load_element(&mut self, offset: u32) -> (Element<T>, MemoryChunks<T>) {
        let mut data = [0; 32];
        let chunks = self.load_to(offset, 32, &mut data);
        (Element { data, label: None }, chunks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A load reads, byte by byte, the last write that covers each byte, and joins the bytes one
    /// label gave in a row.
    #[test]
    fn a_load_is_each_byte_from_its_last_write() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut below = |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) % n) as usize
        };
        for _ in 0..200 {
            let mut memory: Memory<u8> = Memory::new();
            for _ in 0..below(24) {
                let offset = below(96) as u32;
                let label = (below(3) != 0).then(|| below(4) as u8);
                match (below(8), label) {
                    (0, Some(label)) => memory.store_symbolic_empty(offset, label),
                    _ => {
                        let data = (0..below(40)).map(|_| below(256) as u8).collect();
                        memory.store(offset, data, label)
                    }
                }
            }
            let (offset, size) = (below(120), below(64));
            let mut bytes = vec![0u8; size];
            let mut chunks: Vec<MemoryChunk<u8>> = Vec::new();
            for (idx, byte) in bytes.iter_mut().enumerate() {
                let at = idx + offset;
                let Some((off, el)) =
                    memory.data.iter().rev().find(|(off, el)| {
                        (*off as usize..*off as usize + el.data.len()).contains(&at)
                    })
                else {
                    continue;
                };
                let rel = at - *off as usize;
                *byte = el.data[rel];
                let Some(label) = el.label else { continue };
                match chunks.last_mut() {
                    Some(last)
                        if last.src_label == label
                            && last.src_range.end == rel
                            && last.dst_range.end == idx =>
                    {
                        last.src_range.end += 1;
                        last.dst_range.end += 1;
                    }
                    _ => chunks.push(MemoryChunk {
                        dst_range: idx..idx + 1,
                        src_range: rel..rel + 1,
                        src_label: label,
                    }),
                }
            }
            let (loaded, layout) = memory.load(offset as u32, size as u32);
            assert_eq!((loaded, layout.chunks), (bytes, chunks), "{memory:?}");
        }
    }

    #[test]
    fn test_new_memory_is_empty() {
        let mem: Memory<String> = Memory::new();
        assert!(mem.data.is_empty());
        assert_eq!(mem.size(), 0);
    }

    #[test]
    fn symbolic_empty_overlay_preserves_only_label_metadata() {
        let mut mem = Memory::new();
        mem.store(0, vec![1, 2, 3], Some("bytes"));
        mem.store_symbolic_empty(0x1000, "dynamic bytes");

        assert_eq!(mem.size(), 3);
        assert_eq!(mem.load(0, 3).0, [1, 2, 3]);
        assert_eq!(mem.last_mut(0x1000).unwrap().label, Some("dynamic bytes"));
    }

    #[test]
    fn shorter_overwrite_preserves_tail_and_merges_contiguous_labels() {
        let mut mem = Memory::new();
        mem.store(10, vec![1, 2, 3, 4, 5, 6], Some('a'));
        mem.store(10, vec![7, 8], Some('a'));
        mem.store(13, vec![9], None);
        mem.store_symbolic_empty(11, 'b');

        let (bytes, labels) = mem.load(9, 8);
        assert_eq!(bytes, [0, 7, 8, 3, 9, 5, 6, 0]);
        assert_eq!(labels.size, 8);
        assert_eq!(
            labels.chunks,
            [
                MemoryChunk {
                    dst_range: 1..4,
                    src_range: 0..3,
                    src_label: 'a',
                },
                MemoryChunk {
                    dst_range: 5..7,
                    src_range: 4..6,
                    src_label: 'a',
                },
            ]
        );
    }

    #[test]
    fn size_tracks_edits_to_latest_and_earlier_writes() {
        let mut mem = Memory::new();
        mem.store(10, vec![1; 4], None);
        mem.store(4, vec![2; 20], Some('a'));
        assert_eq!(mem.size(), 24);
        mem.last_mut(4).unwrap().data.truncate(1);
        assert_eq!(mem.size(), 14);
        assert_eq!(mem.load(10, 4).0, [1; 4]);

        mem.store_symbolic_empty(100, 'a');
        mem.update_nonempty(|el| el.data.resize(32, 3));
        assert_eq!(mem.size(), 42);
        assert_eq!(mem.load(40, 2).0, [3, 3]);
        assert!(mem.last_mut(100).unwrap().data.is_empty());
        mem.update_nonempty(|el| el.data.truncate(1));
        assert_eq!(mem.size(), 11);
        mem.store(0, vec![4], None);
        assert_eq!(mem.size(), 11);
    }

    #[test]
    fn spans_do_not_wrap_at_the_largest_offset() {
        let mut mem = Memory::new();
        mem.store(0, vec![9], None);
        mem.store(u32::MAX, vec![1, 2], Some('a'));
        assert_eq!(mem.size(), u64::from(u32::MAX) + 2);
        assert_eq!(mem.load(u32::MAX - 1, 4).0, [0, 1, 2, 0]);
        assert_eq!(mem.load(0, 2).0, [9, 0]);
    }

    #[test]
    fn switch_to_index_mid_read_and_extend_it_on_demand() {
        let mut mem = Memory::new();
        mem.store(0, vec![1; 8], Some('a'));
        mem.store(2, vec![2; 3], Some('b'));
        mem.store(10, vec![3; 2], Some('c'));
        mem.store_symbolic_empty(1, 'd');
        let mut scan = mem.clone();

        // The first span uses the remaining scan allowance. Finish this same
        // MLOAD from the index, including the old tail, gap and final write.
        mem.visits = INDEX_AFTER_VISITS - mem.data.len();
        assert_eq!(mem.load_element(0), scan.load_element(0));
        assert_eq!(mem.visits, INDEX_AFTER_VISITS);
        assert_eq!(mem.index.as_ref().unwrap().indexed, 4);

        for m in [&mut mem, &mut scan] {
            m.store(1, vec![4; 10], Some('a'));
            m.store(1, vec![5; 2], Some('a'));
            m.store(u32::MAX, vec![6; 2], Some('b'));
        }
        assert_eq!(mem.load(0, 14), scan.load(0, 14));
        assert_eq!(mem.load(u32::MAX - 1, 4), scan.load(u32::MAX - 1, 4));
        assert_eq!(mem.visits, INDEX_AFTER_VISITS);
        assert_eq!(mem.index.as_ref().unwrap().indexed, 7);
    }

    #[test]
    fn indexed_forks_keep_independent_writes_and_resizes() {
        let mut parent = Memory::new();
        parent.store(0, vec![1; 6], Some('a'));
        parent.visits = INDEX_AFTER_VISITS;
        let original = parent.load(0, 8);

        let mut child = parent.clone();
        assert_eq!(child.load(0, 8), original);
        assert!(Rc::ptr_eq(
            parent.index.as_ref().unwrap(),
            child.index.as_ref().unwrap()
        ));
        child.store(2, vec![2; 6], Some('b'));
        child.last_mut(2).unwrap().data.truncate(3);
        assert_eq!(child.load(0, 8).0, [1, 1, 2, 2, 2, 1, 0, 0]);

        child.last_mut(2).unwrap().data.truncate(1);
        assert_eq!(child.load(0, 8).0, [1, 1, 2, 1, 1, 1, 0, 0]);
        child.visits = INDEX_AFTER_VISITS;
        child.load(0, 8);
        child.update_nonempty(|el| el.data.truncate(1));
        assert_eq!(child.load(0, 8).0, [1, 0, 2, 0, 0, 0, 0, 0]);
        assert_eq!(parent.load(0, 8), original);
    }

    #[test]
    fn test_store_and_load_simple() {
        let mut mem: Memory<String> = Memory::new();
        let data_to_store = vec![1, 2, 3, 4];
        let label = "label1".to_string();
        mem.store(10, data_to_store.clone(), Some(label.clone()));

        let (loaded_data, labels) = mem.load(10, 4);
        assert_eq!(loaded_data, data_to_store);
        assert_eq!(
            labels.chunks,
            vec![MemoryChunk {
                dst_range: 0..4,
                src_range: 0..4,
                src_label: label.clone(),
            }]
        );

        // Test loading partial data
        let (loaded_partial, labels_partial) = mem.load(11, 2);
        assert_eq!(loaded_partial, vec![2, 3]);
        assert_eq!(
            labels_partial,
            MemoryChunks {
                chunks: vec![MemoryChunk {
                    dst_range: 0..2,
                    src_range: 1..3,
                    src_label: label.clone(),
                }],
                size: 2,
            }
        );

        // Test loading with zero padding
        let (loaded_padded, labels_padded) = mem.load(8, 8);
        assert_eq!(loaded_padded, vec![0, 0, 1, 2, 3, 4, 0, 0]);
        assert_eq!(
            labels_padded,
            MemoryChunks {
                chunks: vec![
                    // 0..2 are zero-padded
                    MemoryChunk {
                        dst_range: 2..6,
                        src_range: 0..4,
                        src_label: label.clone(),
                    },
                    // 6..8 are zero-padded
                ],
                size: 8,
            }
        );
    }

    #[test]
    fn test_store_overwrite() {
        let mut mem: Memory<u32> = Memory::new();
        mem.store(0, vec![1; 5], Some(1)); // Store 5 bytes at offset 0
        mem.store(2, vec![2; 5], Some(2)); // Store 5 bytes at offset 2 (overlaps)
        assert_eq!(mem.size(), 7);

        let (loaded_data, labels) = mem.load(0, 7);
        assert_eq!(loaded_data, vec![1, 1, 2, 2, 2, 2, 2]);
        assert_eq!(
            labels,
            MemoryChunks {
                chunks: vec![
                    MemoryChunk {
                        dst_range: 0..2,
                        src_range: 0..2,
                        src_label: 1,
                    },
                    MemoryChunk {
                        dst_range: 2..7,
                        src_range: 0..5,
                        src_label: 2,
                    }
                ],
                size: 7,
            }
        );
    }

    #[test]
    fn test_store_non_overlapping() {
        let mut mem: Memory<char> = Memory::new();
        mem.store(0, vec![10; 2], Some('a'));
        mem.store(5, vec![20; 3], Some('b'));
        assert_eq!(mem.size(), 8);

        let (loaded_data, labels) = mem.load(0, 8);
        assert_eq!(loaded_data, vec![10, 10, 0, 0, 0, 20, 20, 20]);
        assert_eq!(
            labels,
            MemoryChunks {
                chunks: vec![
                    MemoryChunk {
                        dst_range: 0..2,
                        src_range: 0..2,
                        src_label: 'a',
                    },
                    // 2..5 are zero-padded
                    MemoryChunk {
                        dst_range: 5..8,
                        src_range: 0..3,
                        src_label: 'b',
                    }
                ],
                size: 8,
            }
        );
    }

    #[test]
    fn test_load_element_simple() {
        let mut mem: Memory<String> = Memory::new();
        let mut data_to_store = vec![0; 32];
        data_to_store[0] = 1;
        data_to_store[31] = 255;
        mem.store(0, data_to_store.clone(), Some("word1".to_string()));

        let (element, labels) = mem.load_element(0);
        let expected_element_data: [u8; 32] = data_to_store.try_into().unwrap();
        assert_eq!(element.data, expected_element_data);
        assert_eq!(element.label, None);
        assert_eq!(
            labels,
            MemoryChunks {
                chunks: vec![MemoryChunk {
                    dst_range: 0..32,
                    src_range: 0..32,
                    src_label: "word1".to_string(),
                }],
                size: 32,
            }
        );
    }

    #[test]
    fn test_load_element_overwrite() {
        let mut mem: Memory<u8> = Memory::new();
        mem.store(0, vec![1; 32], Some(1));
        mem.store(16, vec![2; 32], Some(2));

        let (element, labels) = mem.load_element(0);

        let expected_data = [
            1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
            2, 2, 2,
        ];
        assert_eq!(element.data, expected_data);
        assert_eq!(element.label, None);
        assert_eq!(
            labels,
            MemoryChunks {
                chunks: vec![
                    MemoryChunk {
                        dst_range: 0..16,
                        src_range: 0..16,
                        src_label: 1,
                    },
                    MemoryChunk {
                        dst_range: 16..32,
                        src_range: 0..16,
                        src_label: 2,
                    }
                ],
                size: 32,
            }
        );
    }

    #[test]
    fn test_load_element_partial_writes() {
        let mut mem: Memory<u8> = Memory::new();
        mem.store(0, vec![1; 10], Some(1)); // [0..10)
        mem.store(5, vec![2; 10], Some(2)); // Overlaps [5..15)
        mem.store(20, vec![3; 10], Some(3)); // Separate [20..30)

        let (element, labels) = mem.load_element(0); // Load word at 0 [0..32)

        let expected_data = [
            1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 0, 0, 0, 0, 0, 3, 3, 3, 3, 3, 3, 3, 3, 3,
            3, 0, 0,
        ];

        assert_eq!(element.data, expected_data);
        assert_eq!(element.label, None);
        assert_eq!(
            labels,
            MemoryChunks {
                chunks: vec![
                    MemoryChunk {
                        dst_range: 0..5,
                        src_range: 0..5,
                        src_label: 1,
                    },
                    MemoryChunk {
                        dst_range: 5..15,
                        src_range: 0..10,
                        src_label: 2,
                    },
                    // 15..20 are zero-padded
                    MemoryChunk {
                        dst_range: 20..30,
                        src_range: 0..10,
                        src_label: 3,
                    }
                ],
                size: 32,
            }
        );
    }

    #[test]
    fn test_size() {
        let mut mem: Memory<bool> = Memory::new();
        assert_eq!(mem.size(), 0);

        mem.store(10, vec![0; 5], None); // [10..15) -> size 15
        assert_eq!(mem.size(), 15);

        mem.store(0, vec![0; 5], None); // [0..5) -> size still 15
        assert_eq!(mem.size(), 15);

        mem.store(20, vec![0; 10], None); // [20..30) -> size 30
        assert_eq!(mem.size(), 30);

        mem.store(25, vec![0; 10], None); // [25..35) -> size 35
        assert_eq!(mem.size(), 35);
    }

    #[test]
    fn test_load_from_memory_chunks() {
        let mut mem: Memory<String> = Memory::new();
        mem.store(0, vec![1, 2, 3, 4], Some("data1".to_string()));
        mem.store(10, vec![5, 6, 7, 8], Some("data2".to_string()));

        let (loaded_data, labels) = mem.load(0, 14);
        assert_eq!(loaded_data, vec![1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 5, 6, 7, 8]);
        assert_eq!(
            labels,
            MemoryChunks {
                chunks: vec![
                    MemoryChunk {
                        dst_range: 0..4,
                        src_range: 0..4,
                        src_label: "data1".to_string(),
                    },
                    // Zero-padded from [4..10)
                    MemoryChunk {
                        dst_range: 10..14,
                        src_range: 0..4,
                        src_label: "data2".to_string(),
                    }
                ],
                size: 14,
            }
        );

        let labels_loaded = labels.load(10, 2);
        assert_eq!(
            labels_loaded,
            MemoryChunks {
                chunks: vec![MemoryChunk {
                    dst_range: 0..2,
                    src_range: 0..2,
                    src_label: "data2".to_string(),
                }],
                size: 2,
            }
        );

        let labels_loaded = labels.load(3, 8);
        assert_eq!(
            labels_loaded,
            MemoryChunks {
                chunks: vec![
                    MemoryChunk {
                        dst_range: 0..1,
                        src_range: 3..4,
                        src_label: "data1".to_string(),
                    },
                    MemoryChunk {
                        dst_range: 7..8,
                        src_range: 0..1,
                        src_label: "data2".to_string(),
                    }
                ],
                size: 8,
            }
        );

        let labels_loaded = labels.load(10, 4);
        assert_eq!(
            labels_loaded,
            MemoryChunks {
                chunks: vec![MemoryChunk {
                    dst_range: 0..4,
                    src_range: 0..4,
                    src_label: "data2".to_string(),
                }],
                size: 4,
            }
        );
    }

    #[test]
    fn test_load_from_memory_chunks_second() {
        let mut mem: Memory<String> = Memory::new();
        mem.store(0, vec![1, 2, 3, 4], Some("data1".to_string()));
        mem.store(4, vec![5, 6, 7, 8], Some("data2".to_string()));

        let (loaded_data, labels) = mem.load(0, 8);
        assert_eq!(loaded_data, vec![1, 2, 3, 4, 5, 6, 7, 8]);

        let labels_loaded = labels.load(4, 4);
        assert_eq!(
            labels_loaded,
            MemoryChunks {
                chunks: vec![MemoryChunk {
                    dst_range: 0..4,
                    src_range: 0..4,
                    src_label: "data2".to_string(),
                }],
                size: 4,
            }
        );
    }
}
