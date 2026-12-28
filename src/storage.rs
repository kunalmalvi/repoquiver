//! Persists the index between runs.
//!
//! The index is one file, `.repoquiver/index.bin`: a magic number, a format
//! version, an HMAC-SHA256 tag, then the file snapshots as independently
//! gzipped JSON chunks, so that all cores can read and write it. It is
//! replaced atomically, and `index.lock` stays locked while the storage is
//! open so that only one server writes it; others may read it. An index that
//! would be too large to load is not saved. The Badger `index/` directory of
//! earlier versions is left alone.
//!
//! The index holds file contents that are served in place of the files, and a
//! repository can commit a `.repoquiver` directory. So the tag is made with a
//! random key of this user, stored outside the project next to the project
//! history, and a file without a matching tag is indexed again.

use std::borrow::Cow;
use std::fs::{self, File, TryLockError};
use std::io::{self, BufWriter, ErrorKind, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use anyhow::{anyhow, bail, Result};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use rayon::prelude::*;
use sha2::{Digest, Sha256};

use crate::datadir;
use crate::datadir::files::{
    create_private, io_message, path_error, rename_with_retry, write_atomic,
};
use crate::model::FileSnapshot;
use crate::{project, util};

const INDEX_FILE: &str = "index.bin";
const TEMP_FILE: &str = "index.bin.tmp";
pub(crate) const LOCK_FILE: &str = "index.lock";

const MAGIC: &[u8; 4] = b"RQIX";
/// Raise this when the stored layout changes; older files are then ignored and
/// the project is indexed again.
const FORMAT_VERSION: u32 = 3;
/// The magic number, the version, and the tag.
const HEADER_BYTES: usize = 8 + TAG_BYTES;
const TAG_BYTES: usize = 32;

const KEY_FILE: &str = "index.key";
const KEY_LOCK_FILE: &str = "index.key.lock";
const KEY_BYTES: usize = 32;

/// Caps the index file as stored.
const MAX_INDEX_BYTES: u64 = 1 << 30;
/// Caps the index once decompressed, however small the file is.
const MAX_DECODED_BYTES: u64 = 2 << 30;
/// Caps one decompressed chunk, which bounds the memory of a parallel read.
const MAX_CHUNK_BYTES: u64 = 256 << 20;
/// How much file content goes into one chunk.
const CHUNK_CONTENT_BYTES: usize = 4 << 20;

/// What a stored index may not exceed, checked alike when saving and loading.
#[derive(Clone, Copy)]
struct Limits {
    file: u64,
    decoded: u64,
    chunk: u64,
}

const LIMITS: Limits = Limits {
    file: MAX_INDEX_BYTES,
    decoded: MAX_DECODED_BYTES,
    chunk: MAX_CHUNK_BYTES,
};

/// The index is larger than what would be loaded again, so it is not saved.
#[derive(Debug)]
pub struct TooLarge {
    what: &'static str,
    limit: u64,
}

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { what, limit } = self;
        write!(
            f,
            "the index is too large to save ({what} would exceed {limit} bytes); \
             it is built again at each start"
        )
    }
}

impl std::error::Error for TooLarge {}

/// A stored index that decompresses to more than may be loaded.
#[derive(Debug)]
struct Oversized(u64);

impl std::fmt::Display for Oversized {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "failed to decompress graph entry: larger than {} bytes",
            self.0
        )
    }
}

impl std::error::Error for Oversized {}

/// Another process has the index open.
#[derive(Debug)]
struct Locked(String);

impl std::fmt::Display for Locked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Locked {}

pub trait Storage: Send + Sync {
    /// Replaces everything stored with these files.
    fn save(&self, files: &[Arc<FileSnapshot>]) -> Result<()>;
    fn load(&self) -> Result<Vec<FileSnapshot>>;
    /// Says which records, in path order, the last [`Storage::load`] became, so
    /// that the next save can tell which of them have not changed.
    fn loaded(&self, _files: &[Arc<FileSnapshot>]) {}
    /// Whether saved files survive a restart.
    fn persistent(&self) -> bool;
}

/// Used when the on-disk index is unavailable, and in tests.
#[derive(Default)]
pub struct MemoryStorage {
    files: Mutex<Vec<Arc<FileSnapshot>>>,
}

impl Storage for MemoryStorage {
    fn save(&self, files: &[Arc<FileSnapshot>]) -> Result<()> {
        *self.files.lock().unwrap_or_else(|e| e.into_inner()) = files.to_vec();
        Ok(())
    }

    fn load(&self) -> Result<Vec<FileSnapshot>> {
        let files = self.files.lock().unwrap_or_else(|e| e.into_inner());
        Ok(files.iter().map(|f| (**f).clone()).collect())
    }

    fn persistent(&self) -> bool {
        false
    }
}

/// The on-disk index of one project. Dropping it releases the lock.
pub struct DiskStorage {
    project: PathBuf,
    dir: PathBuf,
    signer: Signer,
    /// The chunks of the file as this process last wrote it.
    writing: Mutex<Vec<Written>>,
    /// [`LIMITS`], except in tests.
    limits: Limits,
    /// How much content there was when the index was last too large, so that
    /// it is not compressed again only to be refused.
    refused: Mutex<Option<(u64, &'static str, u64)>>,
    /// `None` when another process holds the index: it can only be read.
    lock: Option<File>,
}

/// A chunk as written, so that it need not be compressed again while it holds
/// the same files.
struct Written {
    /// How many files it holds.
    count: usize,
    /// Empty for a chunk that was read but not yet matched to its records.
    /// A weak reference keeps the address of a replaced file from being used
    /// again, so equal addresses mean an unchanged file.
    files: Vec<Weak<FileSnapshot>>,
    /// The path of the last file, which stays the end of this chunk.
    last: String,
    /// Where it lies in the body.
    range: Range<usize>,
    /// Its length once decompressed.
    decoded: u64,
    hash: [u8; 32],
}

impl Drop for DiskStorage {
    fn drop(&mut self) {
        // As for `datadir::LockGuard`: release now, not when the last copy of
        // the handle goes away.
        if let Some(lock) = &self.lock {
            let _ = lock.unlock();
        }
    }
}

impl DiskStorage {
    /// Fails when the signing key cannot be stored in `history_dir` (by
    /// default the user configuration directory), when the data directory is
    /// unusable, or when another server holds the index.
    pub fn open(project: &Path, history_dir: Option<&Path>) -> Result<Self> {
        let mut storage = Self::unlocked(project, history_dir)?;
        let lock_path = storage.dir.join(LOCK_FILE);
        let lock = datadir::open_lock_file(&lock_path).map_err(|error| {
            anyhow!(
                "failed to open index database: {}",
                path_error("open", &lock_path, &error)
            )
        })?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(Locked(format!(
                    "failed to open index database: Cannot acquire lock on \"{}\".  Another \
                     process is using this index. err: resource temporarily unavailable",
                    lock_path.display()
                ))
                .into())
            }
            Err(TryLockError::Error(error)) => bail!(
                "failed to open index database: Cannot acquire lock on \"{}\". err: {}",
                lock_path.display(),
                io_message(&error)
            ),
        }
        // Left behind if a server died while saving.
        let _ = fs::remove_file(storage.dir.join(TEMP_FILE));
        storage.lock = Some(lock);
        Ok(storage)
    }

    /// The index without its lock, for reading what its holder has saved.
    fn unlocked(project: &Path, history_dir: Option<&Path>) -> Result<Self> {
        let signer = Signer::new(project, history_dir)
            .map_err(|error| anyhow!("cannot protect the index file: {error}"))?;
        let dir = datadir::ensure(project, &[])
            .map_err(|error| anyhow!("failed to create storage dir: {error}"))?;
        Ok(Self {
            project: project.to_path_buf(),
            dir,
            signer,
            writing: Mutex::default(),
            limits: LIMITS,
            refused: Mutex::default(),
            lock: None,
        })
    }

    /// Removes an index that no start could load, as earlier releases saved
    /// them. It would be read in vain each time, and it need not be replaced.
    fn discard(&self, path: &Path) {
        if self.lock.is_some() {
            let _ = fs::remove_file(path);
        }
    }

    /// Writes a new index to `temp`, copying from the current one the chunks
    /// that `written` shows to be unchanged.
    fn write_temp(
        &self,
        temp: &Path,
        files: &[&Arc<FileSnapshot>],
        written: &[Written],
    ) -> Result<Vec<Written>> {
        let limits = self.limits;
        let current = (!written.is_empty())
            .then(|| {
                let path = self.dir.join(INDEX_FILE);
                util::read_within(&self.project, &path, limits.file).ok()
            })
            .flatten();
        let old_body = current
            .as_deref()
            .and_then(|data| data.get(HEADER_BYTES..))
            .unwrap_or_default();
        let groups = regroup(files, written);
        let chunks = groups
            .par_iter()
            .map(|group| match unchanged(group, written, old_body) {
                Some((bytes, chunk)) => Ok((Cow::Borrowed(bytes), chunk.decoded, chunk.hash)),
                None => compress(group).map(|(bytes, decoded)| {
                    let hash = Sha256::digest(&bytes).into();
                    (Cow::Owned(bytes), decoded, hash)
                }),
            })
            .collect::<Result<Vec<(Cow<[u8]>, u64, [u8; 32])>>>()?;

        // The parts of the body are signed and written without joining them.
        let table = chunk_table(chunks.iter().map(|(bytes, ..)| bytes.len()));
        let mut body = vec![table.as_slice()];
        body.extend(chunks.iter().map(|(bytes, ..)| &**bytes));
        // What `load` would refuse.
        let too_large = |what, limit| Err(TooLarge { what, limit }.into());
        if chunks.iter().map(|(_, decoded, _)| decoded).sum::<u64>() > limits.decoded {
            return too_large("its decompressed size", limits.decoded);
        }
        let chunk_limit = limits.chunk.min(limits.decoded);
        if chunks.iter().any(|(_, decoded, _)| *decoded > chunk_limit) {
            return too_large("a decompressed chunk", chunk_limit);
        }
        let stored: usize = body.iter().map(|part| part.len()).sum();
        if (HEADER_BYTES + stored) as u64 > limits.file {
            return too_large("the file", limits.file);
        }
        let mut header = [MAGIC.as_slice(), &FORMAT_VERSION.to_le_bytes()].concat();
        let tag = self.signer.tag(&header, &body);
        header.extend(tag);
        let mut file = create_private(temp)?;
        file.write_all(&header)?;
        for part in &body {
            file.write_all(part)?;
        }
        file.sync_all()?;

        let mut end = table.len();
        Ok(groups
            .iter()
            .zip(&chunks)
            .map(|(group, (bytes, decoded, hash))| {
                let range = end..end + bytes.len();
                end = range.end;
                Written {
                    count: group.len(),
                    files: group.iter().map(|file| Arc::downgrade(file)).collect(),
                    last: group.last().map_or_else(String::new, |f| f.path.clone()),
                    range,
                    decoded: *decoded,
                    hash: *hash,
                }
            })
            .collect())
    }
}

impl Storage for DiskStorage {
    fn save(&self, files: &[Arc<FileSnapshot>]) -> Result<()> {
        if self.lock.is_none() {
            bail!("the index is held by another process");
        }
        // The decompressed index holds at least the content.
        let content: u64 = files.iter().map(|file| file.content.len() as u64).sum();
        let mut refused = self.refused.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, what, limit)) = refused.filter(|(before, ..)| content >= *before) {
            return Err(TooLarge { what, limit }.into());
        }
        if content > self.limits.decoded {
            return Err(TooLarge {
                what: "its decompressed size",
                limit: self.limits.decoded,
            }
            .into());
        }
        let mut sorted: Vec<&Arc<FileSnapshot>> = files.iter().collect();
        sorted.sort_by(|a, b| a.path.cmp(&b.path));

        let mut written = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let temp = self.dir.join(TEMP_FILE);
        let _ = fs::remove_file(&temp);
        let saved = self.write_temp(&temp, &sorted, &written).and_then(|next| {
            rename_with_retry(&temp, &self.dir.join(INDEX_FILE))?;
            Ok(next)
        });
        match saved {
            Ok(next) => {
                *written = next;
                *refused = None;
                Ok(())
            }
            Err(error) => {
                let _ = fs::remove_file(&temp);
                match error.downcast::<TooLarge>() {
                    Ok(too_large) => {
                        *refused = Some((content, too_large.what, too_large.limit));
                        Err(too_large.into())
                    }
                    Err(error) => Err(anyhow!("failed to write graph data: {error}")),
                }
            }
        }
    }

    /// Nothing saved yet is an empty list. A damaged file, one this user did
    /// not write, or one in another format, is an error the caller can log
    /// before indexing again.
    fn load(&self) -> Result<Vec<FileSnapshot>> {
        let path = self.dir.join(INDEX_FILE);
        let data = match util::read_within(&self.project, &path, self.limits.file) {
            Ok(data) => data,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                if error.kind() == ErrorKind::FileTooLarge {
                    self.discard(&path);
                }
                return Err(path_error("open", &path, &error));
            }
        };
        let Some((header, body)) = data.split_first_chunk::<HEADER_BYTES>() else {
            bail!("failed to load graph data: {} is truncated", path.display());
        };
        let (signed, tag) = header.split_at(HEADER_BYTES - TAG_BYTES);
        let (magic, version) = signed.split_at(MAGIC.len());
        if magic != MAGIC {
            bail!(
                "failed to load graph data: {} is not an index file",
                path.display()
            );
        }
        if version != FORMAT_VERSION.to_le_bytes() {
            let version = u32::from_le_bytes(version.try_into()?);
            bail!("unsupported graph snapshot version {version}");
        }
        // Checked before anything in the body is interpreted.
        if !same(&self.signer.tag(signed, &[body]), tag) {
            bail!(
                "failed to load graph data: {} is damaged or was not written by this user",
                path.display()
            );
        }
        let (decoded, lengths) = decode(body, self.limits).inspect_err(|error| {
            if error.is::<Oversized>() {
                self.discard(&path);
            }
        })?;
        *self.writing.lock().unwrap_or_else(|e| e.into_inner()) = layout(body, &decoded, &lengths);
        let mut files: Vec<FileSnapshot> = decoded.into_iter().flatten().collect();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }

    fn loaded(&self, mut files: &[Arc<FileSnapshot>]) {
        let mut written = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        for chunk in written.iter_mut() {
            let Some((group, rest)) = files.split_at_checked(chunk.count) else {
                break;
            };
            if group.last().is_none_or(|file| file.path != chunk.last) {
                break;
            }
            chunk.files = group.iter().map(Arc::downgrade).collect();
            files = rest;
        }
    }

    fn persistent(&self) -> bool {
        self.lock.is_some()
    }
}

/// Consecutive files holding about `CHUNK_CONTENT_BYTES` of content each.
fn chunks<'a, 'f>(mut files: &'a [&'f Arc<FileSnapshot>]) -> Vec<&'a [&'f Arc<FileSnapshot>]> {
    let mut chunks = Vec::new();
    while !files.is_empty() {
        let mut bytes = 0;
        let end = files
            .iter()
            .position(|file| {
                bytes += file.content.len();
                bytes >= CHUNK_CONTENT_BYTES
            })
            .map_or(files.len(), |last| last + 1);
        let (chunk, rest) = files.split_at(end);
        chunks.push(chunk);
        files = rest;
    }
    chunks
}

/// The files of each chunk, in path order. The ends of the chunks last written
/// are kept, so that editing a file does not move every boundary after it.
fn regroup<'a, 'f>(
    mut files: &'a [&'f Arc<FileSnapshot>],
    written: &[Written],
) -> Vec<&'a [&'f Arc<FileSnapshot>]> {
    let Some((_, ended)) = written.split_last() else {
        return chunks(files);
    };
    let mut groups = Vec::new();
    // The last chunk takes whatever follows the others.
    for last in ended.iter().map(|chunk| Some(&chunk.last)).chain([None]) {
        let end = last.map_or(files.len(), |last| {
            files.partition_point(|file| file.path <= *last)
        });
        let (group, rest) = files.split_at(end);
        files = rest;
        let bytes: usize = group.iter().map(|file| file.content.len()).sum();
        if bytes > 2 * CHUNK_CONTENT_BYTES {
            groups.extend(chunks(group));
        } else if !group.is_empty() {
            groups.push(group);
        }
    }
    groups
}

/// The chunk already in `body` that holds exactly these files, with its bytes.
fn unchanged<'a, 'w>(
    group: &[&Arc<FileSnapshot>],
    written: &'w [Written],
    body: &'a [u8],
) -> Option<(&'a [u8], &'w Written)> {
    let last = &group.last()?.path;
    let at = written
        .binary_search_by(|chunk| chunk.last.cmp(last))
        .ok()?;
    let chunk = &written[at];
    let same = chunk.files.len() == group.len()
        && chunk
            .files
            .iter()
            .zip(group)
            .all(|(old, new)| std::ptr::eq(old.as_ptr(), Arc::as_ptr(new)));
    if !same {
        return None;
    }
    let bytes = body.get(chunk.range.clone())?;
    // The file may have been changed since: only what this process wrote may be
    // signed again.
    (<[u8; 32]>::from(Sha256::digest(bytes)) == chunk.hash).then_some((bytes, chunk))
}

/// Counts what is written through it.
struct Counted<W> {
    out: W,
    bytes: u64,
}

impl<W: Write> Write for Counted<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let written = self.out.write(data)?;
        self.bytes += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// A chunk, and how long it is before compression.
fn compress(chunk: &[&Arc<FileSnapshot>]) -> Result<(Vec<u8>, u64)> {
    let mut out = BufWriter::new(Counted {
        out: GzEncoder::new(Vec::new(), Compression::new(4)),
        bytes: 0,
    });
    serde_json::to_writer(&mut out, chunk)?;
    let counted = out.into_inner().map_err(|e| e.into_error())?;
    Ok((counted.out.finish()?, counted.bytes))
}

/// The start of an index body: the number of chunks, then the length of each.
/// The chunks follow.
fn chunk_table(lengths: impl ExactSizeIterator<Item = usize>) -> Vec<u8> {
    let count = lengths.len();
    std::iter::once(count)
        .chain(lengths)
        .flat_map(|n| (n as u64).to_le_bytes())
        .collect()
}

#[cfg(test)]
fn frame(chunks: &[Vec<u8>]) -> Vec<u8> {
    [chunk_table(chunks.iter().map(Vec::len)), chunks.concat()].concat()
}

#[cfg(test)]
fn encode(files: &[&Arc<FileSnapshot>]) -> Result<Vec<u8>> {
    let compressed = chunks(files)
        .into_iter()
        .map(|chunk| compress(chunk).map(|(bytes, _)| bytes))
        .collect::<Result<Vec<Vec<u8>>>>()?;
    Ok(frame(&compressed))
}

/// The chunks of a body, or `None` when its lengths do not add up.
fn unframe(body: &[u8]) -> Option<Vec<&[u8]>> {
    let (count, mut rest) = body.split_first_chunk::<8>()?;
    let count = usize::try_from(u64::from_le_bytes(*count)).ok()?;
    let table = count.checked_mul(8)?;
    let (lengths, mut data) = rest.split_at_checked(table)?;
    rest = lengths;
    let mut chunks = Vec::with_capacity(count);
    while let Some((length, tail)) = rest.split_first_chunk::<8>() {
        let length = usize::try_from(u64::from_le_bytes(*length)).ok()?;
        let (chunk, after) = data.split_at_checked(length)?;
        chunks.push(chunk);
        (rest, data) = (tail, after);
    }
    data.is_empty().then_some(chunks)
}

/// The chunks of a body just read, to be matched to their records.
fn layout(body: &[u8], decoded: &[Vec<FileSnapshot>], lengths: &[u64]) -> Vec<Written> {
    let Some(chunks) = unframe(body) else {
        return Vec::new();
    };
    let mut end = 8 + 8 * chunks.len();
    let ranges: Vec<Range<usize>> = chunks
        .iter()
        .map(|chunk| {
            let range = end..end + chunk.len();
            end = range.end;
            range
        })
        .collect();
    chunks
        .par_iter()
        .zip(ranges)
        .zip(decoded.par_iter().zip(lengths))
        .map(|((chunk, range), (files, &decoded))| Written {
            count: files.len(),
            files: Vec::new(),
            last: files.last().map_or_else(String::new, |f| f.path.clone()),
            range,
            decoded,
            hash: Sha256::digest(chunk).into(),
        })
        .collect()
}

/// The files of each chunk in a body, and the decompressed length of each.
fn decode(body: &[u8], limits: Limits) -> Result<(Vec<Vec<FileSnapshot>>, Vec<u64>)> {
    let limit = limits.decoded;
    let Some(chunks) = unframe(body) else {
        bail!("failed to decompress graph entry: the chunk table is damaged");
    };
    let total = AtomicU64::new(0);
    let decoded = chunks
        .into_par_iter()
        .map(|chunk| {
            let cap = limit.min(limits.chunk);
            let mut json = Vec::new();
            GzDecoder::new(chunk)
                .take(cap + 1)
                .read_to_end(&mut json)
                .map_err(|error| anyhow!("failed to decompress graph entry: {error}"))?;
            let length = json.len() as u64;
            if length > cap || total.fetch_add(length, Ordering::Relaxed) + length > limit {
                return Err(Oversized(limit).into());
            }
            let mut files = serde_json::from_slice::<Vec<FileSnapshot>>(&json)
                .map_err(|error| anyhow!("failed to decode graph entry: {error}"))?;
            files.iter_mut().for_each(FileSnapshot::compact);
            Ok((files, length))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(decoded.into_iter().unzip())
}

/// Tags an index with the user's key, for one project.
struct Signer {
    key: [u8; KEY_BYTES],
    /// With links resolved, so that the index of one project is not accepted in
    /// another.
    project: PathBuf,
}

impl Signer {
    fn new(project: &Path, history_dir: Option<&Path>) -> Result<Self> {
        let dir = match history_dir {
            Some(dir) => dir.to_path_buf(),
            None => project::default_dir()?,
        };
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
            .create(&dir)
            .map_err(|error| path_error("mkdir", &dir, &error))?;
        let resolve =
            |path: &Path| fs::canonicalize(path).map_err(|error| path_error("lstat", path, &error));
        let (dir, project) = (resolve(&dir)?, resolve(project)?);
        // A key the repository can supply protects nothing.
        if dir.starts_with(&project) {
            bail!("the key directory {} is inside the project", dir.display());
        }
        let key = user_key(&dir)?;
        Ok(Self { key, project })
    }

    /// Signs `header` and the body made of `parts`.
    fn tag(&self, header: &[u8], parts: &[&[u8]]) -> [u8; TAG_BYTES] {
        let project = self.project.as_os_str().as_encoded_bytes();
        let length = (project.len() as u64).to_le_bytes();
        let mut signed = vec![header, &length, project];
        signed.extend_from_slice(parts);
        hmac_sha256(&self.key, &signed)
    }
}

/// The key stored in `dir`, created on first use.
fn user_key(dir: &Path) -> Result<[u8; KEY_BYTES]> {
    let path = dir.join(KEY_FILE);
    let stored = || {
        let data = util::read_regular(&path, KEY_BYTES as u64).ok()?;
        <[u8; KEY_BYTES]>::try_from(data).ok()
    };
    if let Some(key) = stored() {
        return Ok(key);
    }
    let _lock = datadir::lock(&dir.join(KEY_LOCK_FILE))?;
    // Another process may have just made it.
    if let Some(key) = stored() {
        return Ok(key);
    }
    let mut key = [0; KEY_BYTES];
    fill_random(&mut key).map_err(|error| anyhow!("cannot make a key: {error}"))?;
    write_atomic(&path, ".index-key-", &key)?;
    Ok(key)
}

/// Fills `buffer` from the operating system's random number generator.
#[cfg(not(windows))]
fn fill_random(buffer: &mut [u8]) -> io::Result<()> {
    File::open("/dev/urandom")?.read_exact(buffer)
}

#[cfg(windows)]
fn fill_random(buffer: &mut [u8]) -> io::Result<()> {
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(
            algorithm: *mut std::ffi::c_void,
            buffer: *mut u8,
            length: u32,
            flags: u32,
        ) -> i32;
    }
    const USE_SYSTEM_PREFERRED_RNG: u32 = 2;
    let length = u32::try_from(buffer.len()).map_err(io::Error::other)?;
    // SAFETY: the pointer and length describe `buffer`.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buffer.as_mut_ptr(),
            length,
            USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status < 0 {
        return Err(io::Error::other(format!("BCryptGenRandom: {status:#x}")));
    }
    Ok(())
}

/// HMAC-SHA256 (RFC 2104) of the concatenated `parts`.
fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; TAG_BYTES] {
    const BLOCK: usize = 64;
    let mut block = [0; BLOCK];
    if key.len() > BLOCK {
        block[..TAG_BYTES].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(block.map(|b| b ^ 0x36));
    for part in parts {
        inner.update(part);
    }
    let mut outer = Sha256::new();
    outer.update(block.map(|b| b ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

/// Compares tags in time that does not depend on where they differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |all, (x, y)| all | (x ^ y)) == 0
}

/// Opens the project's on-disk index. When that is not possible (most often
/// because another server holds its lock) it returns memory storage together
/// with the reason.
pub fn open(project: &Path, history_dir: Option<&Path>) -> (Box<dyn Storage>, Option<String>) {
    match DiskStorage::open(project, history_dir) {
        Ok(storage) => (Box::new(storage), None),
        Err(error) => (Box::new(MemoryStorage::default()), Some(error.to_string())),
    }
}

/// As [`open`], for a short-lived command that runs beside the server. When
/// another process holds the index, what it last saved can be read but not
/// replaced, and the last value returned is true.
pub fn open_beside(
    project: &Path,
    history_dir: Option<&Path>,
) -> (Box<dyn Storage>, Option<String>, bool) {
    let memory = || Box::new(MemoryStorage::default());
    match DiskStorage::open(project, history_dir) {
        Ok(storage) => (Box::new(storage), None, false),
        Err(error) if error.is::<Locked>() => match DiskStorage::unlocked(project, history_dir) {
            Ok(storage) => (Box::new(storage), Some(error.to_string()), true),
            Err(error) => (memory(), Some(error.to_string()), true),
        },
        Err(error) => (memory(), Some(error.to_string()), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(path: &str, content: &str) -> Arc<FileSnapshot> {
        Arc::new(FileSnapshot {
            path: path.to_string(),
            language: "go".to_string(),
            content: content.to_string(),
            relationships_resolved: true,
            mod_time: 1_700_000_000_123_456_789,
            non_code: vec![0, 4],
            ..FileSnapshot::default()
        })
    }

    fn disk(project: &Path, keys: &Path) -> DiskStorage {
        DiskStorage::open(project, Some(keys)).unwrap()
    }

    fn temp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn saving_replaces_what_was_stored() {
        let (project, keys) = (temp(), temp());
        {
            let store = disk(project.path(), keys.path());
            assert!(store.persistent());
            assert!(store.load().unwrap().is_empty());
            store
                .save(&[snapshot("b.go", "package b"), snapshot("a.go", "package a")])
                .unwrap();
            assert_eq!(store.load().unwrap()[0].path, "a.go");
            store.save(&[snapshot("c.go", "package c <é>")]).unwrap();
        }
        let reopened = disk(project.path(), keys.path());
        let files = reopened.load().unwrap();
        assert_eq!(files, vec![(*snapshot("c.go", "package c <é>")).clone()]);
        let dir = project.path().join(".repoquiver");
        assert!(!dir.join(TEMP_FILE).exists());
        assert!(
            !dir.join("index").exists(),
            "the Badger directory is not ours"
        );
    }

    #[test]
    fn open_falls_back_to_memory_when_locked() {
        let (project, keys) = (temp(), temp());
        let open = |project: &Path| super::open(project, Some(keys.path()));
        let (holder, reason) = open(project.path());
        assert!(holder.persistent() && reason.is_none(), "{reason:?}");

        let (second, reason) = open(project.path());
        assert!(!second.persistent());
        let reason = reason.unwrap();
        assert!(
            reason.starts_with("failed to open index database: Cannot acquire lock on \"")
                && reason.ends_with(
                    "index.lock\".  Another process is using this index. err: resource \
                     temporarily unavailable"
                ),
            "{reason}"
        );
        second.save(&[snapshot("a.go", "x")]).unwrap();
        assert_eq!(second.load().unwrap().len(), 1);

        drop(holder);
        assert!(open(project.path()).0.persistent());
    }

    #[test]
    fn damaged_files_are_reported_and_then_overwritten() {
        let (project, keys) = (temp(), temp());
        let store = disk(project.path(), keys.path());
        store
            .save(&[snapshot("a.go", &"package a\n".repeat(100))])
            .unwrap();
        let path = project.path().join(".repoquiver").join(INDEX_FILE);
        let good = fs::read(&path).unwrap();

        let mut other_version = good.clone();
        other_version[4] = 99;
        let mut flipped = good.clone();
        flipped[good.len() / 2] ^= 0xff;
        let damaged = [
            Vec::new(),
            good[..3].to_vec(),
            good[..8].to_vec(),
            good[..HEADER_BYTES].to_vec(),
            good[..good.len() / 2].to_vec(),
            good[..good.len() - 1].to_vec(),
            b"not an index file at all".to_vec(),
            flipped,
            other_version,
        ];
        for data in damaged {
            fs::write(&path, &data).unwrap();
            assert!(store.load().is_err(), "accepted {} bytes", data.len());
        }
        store.save(&[snapshot("b.go", "package b")]).unwrap();
        assert_eq!(store.load().unwrap()[0].path, "b.go");
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_data_directory_outside_the_project_degrades() {
        let (project, keys) = (temp(), temp());
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), project.path().join(".repoquiver")).unwrap();
        let (store, reason) = open(project.path(), Some(keys.path()));
        assert!(!store.persistent());
        let reason = reason.unwrap();
        assert!(
            reason.starts_with("failed to create storage dir: refusing to use "),
            "{reason}"
        );
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    }

    /// An index in the right format, tagged with something other than our key.
    fn forged(tag: [u8; TAG_BYTES], files: &[Arc<FileSnapshot>]) -> Vec<u8> {
        let files: Vec<&Arc<FileSnapshot>> = files.iter().collect();
        let header = [MAGIC.as_slice(), &FORMAT_VERSION.to_le_bytes(), &tag].concat();
        [header, encode(&files).unwrap()].concat()
    }

    #[test]
    fn only_an_index_written_by_this_user_for_this_project_is_loaded() {
        let (project, keys) = (temp(), temp());
        let store = disk(project.path(), keys.path());
        let files = [snapshot("a.go", "not what the file says")];
        let path = project.path().join(".repoquiver").join(INDEX_FILE);
        let refused = |data: &[u8]| {
            fs::write(&path, data).unwrap();
            let error = store.load().unwrap_err().to_string();
            assert!(error.contains("not written by this user"), "{error}");
        };

        refused(&forged([0; TAG_BYTES], &files));
        // Written with another user's key.
        let (elsewhere, other_keys) = (temp(), temp());
        let other = disk(elsewhere.path(), other_keys.path());
        other.save(&files).unwrap();
        refused(&fs::read(elsewhere.path().join(".repoquiver").join(INDEX_FILE)).unwrap());
        // Written by this user, but for another project.
        let second = temp();
        disk(second.path(), keys.path()).save(&files).unwrap();
        refused(&fs::read(second.path().join(".repoquiver").join(INDEX_FILE)).unwrap());

        store.save(&files).unwrap();
        assert_eq!(store.load().unwrap().len(), 1);
    }

    #[test]
    fn the_key_is_private_stable_and_outside_the_project() {
        let (project, keys) = (temp(), temp());
        drop(disk(project.path(), keys.path()));
        let path = keys.path().join(KEY_FILE);
        let key = fs::read(&path).unwrap();
        assert_eq!(key.len(), KEY_BYTES);
        drop(disk(project.path(), keys.path()));
        assert_eq!(fs::read(&path).unwrap(), key);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let inside = project.path().join("keys");
        let (store, reason) = open(project.path(), Some(&inside));
        assert!(!store.persistent());
        assert!(reason.unwrap().contains("is inside the project"));

        // Not a directory, so no key can be stored there.
        let (store, reason) = open(project.path(), Some(&path));
        assert!(!store.persistent());
        let reason = reason.unwrap();
        assert!(
            reason.starts_with("cannot protect the index file: "),
            "{reason}"
        );
    }

    fn decoded(decoded: u64) -> Limits {
        Limits { decoded, ..LIMITS }
    }

    #[test]
    fn what_could_not_be_loaded_is_not_saved() {
        let (project, keys) = (temp(), temp());
        // Random enough that compression does not shrink it below the limits.
        let noise = |seed: usize| -> String {
            (0..64u32)
                .flat_map(|i| Sha256::digest([seed as u8, i as u8]))
                .map(|b| format!("{b:02x}"))
                .collect()
        };
        let small = [snapshot("a.go", "package a")];
        let large: Vec<Arc<FileSnapshot>> = (0..4)
            .map(|i| snapshot(&format!("f{i}.go"), &noise(i)))
            .collect();
        // Fits by content, but not once its JSON is counted.
        let escaped = [snapshot("e.go", &"\u{1}".repeat(3000))];
        for (limits, files, what) in [
            (decoded(10_000), &large[..], "its decompressed size"),
            (decoded(10_000), &escaped[..], "its decompressed size"),
            (
                Limits {
                    chunk: 1000,
                    ..LIMITS
                },
                &large[..],
                "a decompressed chunk",
            ),
            (
                Limits {
                    file: 2000,
                    ..LIMITS
                },
                &large[..],
                "the file",
            ),
        ] {
            let mut store = disk(project.path(), keys.path());
            store.limits = limits;
            store.save(&small).unwrap();
            for _ in 0..2 {
                let error = store.save(files).unwrap_err();
                assert!(error.is::<TooLarge>(), "{error}");
                assert!(error.to_string().contains(what), "{error}");
            }
            // What was saved before is still there to be loaded.
            assert_eq!(store.load().unwrap()[0].path, "a.go");
            assert!(!store.dir.join(TEMP_FILE).exists());
            // And it is saved again once it fits.
            store.save(&small).unwrap();
        }
    }

    #[test]
    fn a_stored_index_that_can_never_load_is_removed_by_its_holder() {
        let (project, keys) = (temp(), temp());
        let path = project.path().join(".repoquiver").join(INDEX_FILE);
        let files = [snapshot("a.go", &"package a\n".repeat(1000))];
        for limits in [decoded(2000), Limits { file: 40, ..LIMITS }] {
            let mut store = disk(project.path(), keys.path());
            store.save(&files).unwrap();
            // Another process may only read it.
            let mut beside = DiskStorage::unlocked(project.path(), Some(keys.path())).unwrap();
            beside.limits = limits;
            assert!(beside.load().is_err());
            assert!(path.exists());

            store.limits = limits;
            assert!(store.load().is_err());
            assert!(!path.exists());
            assert!(store.load().unwrap().is_empty());
        }
    }

    #[test]
    fn an_index_too_large_to_save_is_reported_as_not_persistent() {
        let (project, keys) = (temp(), temp());
        let file = project.path().join("a.py");
        fs::write(&file, "x = 1\n").unwrap();
        let mut store = disk(project.path(), keys.path());
        store.limits = decoded(2000);
        let indexer = crate::indexer::Indexer::new(project.path(), 1, Box::new(store));
        indexer.index("").unwrap();
        assert!(indexer.status().persistent);

        fs::write(&file, "x = 1\n".repeat(1000)).unwrap();
        indexer.index("").unwrap();
        // The query side still has the file.
        assert!(indexer.get_file_info("a.py").unwrap().size > 2000);
        let status = indexer.status();
        assert!(!status.persistent);
        assert!(
            status.persist_reason.contains("too large to save"),
            "{}",
            status.persist_reason
        );
        // Not tried again until something changes, so closing is quiet.
        indexer.save().unwrap();
        assert!(!indexer.status().persistent);

        fs::write(&file, "x = 2\n").unwrap();
        indexer.index("").unwrap();
        assert!(indexer.status().persistent);
        indexer.close().unwrap();
    }

    #[test]
    fn what_another_process_holds_can_be_read_but_not_replaced() {
        let (project, keys) = (temp(), temp());
        let beside = || super::open_beside(project.path(), Some(keys.path()));
        let (first, reason, held) = beside();
        assert!(first.persistent() && reason.is_none() && !held);
        first.save(&[snapshot("a.go", "package a")]).unwrap();

        // A save in progress.
        let temp_file = project.path().join(".repoquiver").join(TEMP_FILE);
        fs::write(&temp_file, "half").unwrap();
        let (second, reason, held) = beside();
        assert!(held && reason.unwrap().contains("Another process is using"));
        assert!(!second.persistent());
        assert_eq!(second.load().unwrap()[0].path, "a.go");
        assert!(second.save(&[]).is_err());
        assert!(temp_file.exists(), "the holder's file is not removed");
        assert_eq!(first.load().unwrap().len(), 1);

        drop(first);
        drop(second);
        assert!(!beside().2);
    }

    #[test]
    fn decompression_is_capped() {
        let mut chunk = GzEncoder::new(Vec::new(), Compression::best());
        chunk.write_all(b"[").unwrap();
        chunk.write_all(&vec![b' '; 1 << 20]).unwrap();
        chunk.write_all(b"]").unwrap();
        let chunk = chunk.finish().unwrap();
        assert!(chunk.len() < 4096);
        let body = frame(std::slice::from_ref(&chunk));
        assert!(decode(&body, decoded(2 << 20))
            .unwrap()
            .0
            .concat()
            .is_empty());
        let error = decode(&body, decoded(1 << 16)).unwrap_err().to_string();
        assert!(error.ends_with("larger than 65536 bytes"), "{error}");
        // The limit holds for all chunks together.
        let two = frame(&[chunk.clone(), chunk]);
        let error = decode(&two, decoded(3 << 19)).unwrap_err().to_string();
        assert!(error.contains("larger than"), "{error}");
    }

    #[test]
    fn many_chunks_round_trip_and_a_damaged_table_is_refused() {
        let files: Vec<Arc<FileSnapshot>> = (0..20)
            .map(|i| snapshot(&format!("f{i:02}.go"), &"x".repeat(1 << 20)))
            .collect();
        let refs: Vec<&Arc<FileSnapshot>> = files.iter().collect();
        assert_eq!(chunks(&refs).len(), 5);
        let body = encode(&refs).unwrap();
        let restored = decode(&body, LIMITS).unwrap().0.concat();
        assert!(restored.iter().eq(files.iter().map(Arc::as_ref)));
        for damaged in [
            &body[..4],
            &body[..body.len() - 1],
            &[u64::MAX.to_le_bytes().as_slice(), &body[8..]].concat(),
            &[body.as_slice(), b"extra"].concat(),
        ] {
            assert!(decode(damaged, LIMITS).is_err());
        }
    }

    /// The compressed chunks of the stored index.
    fn stored_chunks(project: &Path) -> Vec<Vec<u8>> {
        let data = fs::read(project.join(".repoquiver").join(INDEX_FILE)).unwrap();
        let chunks = unframe(&data[HEADER_BYTES..]).unwrap();
        chunks.into_iter().map(<[u8]>::to_vec).collect()
    }

    #[test]
    fn only_the_chunks_that_changed_are_written_anew() {
        let (project, keys) = (temp(), temp());
        let store = disk(project.path(), keys.path());
        let large = |path: &str, fill: &str| snapshot(path, &fill.repeat(1 << 20));
        let mut files: Vec<Arc<FileSnapshot>> = (0..20)
            .map(|i| large(&format!("f{i:02}.go"), "x"))
            .collect();
        let saved = |files: &[Arc<FileSnapshot>]| {
            store.save(files).unwrap();
            let loaded = store.load().unwrap();
            let mut expected: Vec<&FileSnapshot> = files.iter().map(Arc::as_ref).collect();
            expected.sort_by(|a, b| a.path.cmp(&b.path));
            assert!(loaded.iter().eq(expected));
            stored_chunks(project.path())
        };
        let first = saved(&files);
        assert_eq!(first.len(), 5);
        assert_eq!(saved(&files), first);

        // An edit that shrinks a file leaves the other chunks where they were.
        files[5] = snapshot("f05.go", "edited");
        let second = saved(&files);
        assert_eq!(second.len(), 5);
        for (at, chunk) in second.iter().enumerate() {
            assert_eq!(*chunk == first[at], at != 1, "chunk {at}");
        }
        // Added and removed files, at both ends and on a boundary.
        files.remove(3);
        files.push(large("a.go", "a"));
        files.push(large("z.go", "z"));
        saved(&files);
        // A chunk that has grown to more than twice its size is divided.
        files.extend((0..12).map(|i| large(&format!("f10-{i:02}.go"), "y")));
        assert!(saved(&files).len() > 7);
        files.clear();
        assert!(saved(&files).is_empty());
    }

    #[test]
    fn the_next_process_keeps_the_chunks_it_loaded() {
        let (project, keys) = (temp(), temp());
        let files: Vec<Arc<FileSnapshot>> = (0..12)
            .map(|i| snapshot(&format!("f{i:02}.go"), &"x".repeat(1 << 20)))
            .collect();
        disk(project.path(), keys.path()).save(&files).unwrap();
        let first = stored_chunks(project.path());

        let store = disk(project.path(), keys.path());
        let mut loaded: Vec<Arc<FileSnapshot>> =
            store.load().unwrap().into_iter().map(Arc::new).collect();
        store.loaded(&loaded);
        loaded[5] = snapshot("f05.go", "edited");
        let written = self::written(&store, &loaded);
        assert_eq!(written, [true, false, true]);
        store.save(&loaded).unwrap();
        let second = stored_chunks(project.path());
        assert_eq!((&second[0], &second[2]), (&first[0], &first[2]));
        assert_eq!(store.load().unwrap()[5].content, "edited");
    }

    /// Which chunks the next save of `files` would copy.
    fn written(store: &DiskStorage, files: &[Arc<FileSnapshot>]) -> Vec<bool> {
        let data = fs::read(store.dir.join(INDEX_FILE)).unwrap();
        let written = store.writing.lock().unwrap();
        let files: Vec<&Arc<FileSnapshot>> = files.iter().collect();
        regroup(&files, &written)
            .into_iter()
            .map(|group| unchanged(group, &written, &data[HEADER_BYTES..]).is_some())
            .collect()
    }

    #[test]
    fn a_chunk_changed_on_disk_is_not_signed_again() {
        let (project, keys) = (temp(), temp());
        let store = disk(project.path(), keys.path());
        let files = [snapshot("a.go", "package a")];
        store.save(&files).unwrap();
        let path = project.path().join(".repoquiver").join(INDEX_FILE);
        let mut data = fs::read(&path).unwrap();
        let last = data.len() - 1;
        data[last] ^= 0xff;
        fs::write(&path, data).unwrap();
        store.save(&files).unwrap();
        assert_eq!(store.load().unwrap()[0].content, "package a");
    }

    #[test]
    fn hmac_matches_the_rfc_4231_vectors() {
        let hex = |bytes: [u8; 32]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(
            hex(hmac_sha256(&[0x0b; 20], &[b"Hi ", b"There"])),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        assert_eq!(
            hex(hmac_sha256(b"Jefe", &[b"what do ya want for nothing?"])),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert_eq!(
            hex(hmac_sha256(
                &[0xaa; 131],
                &[b"Test Using Larger Than Block-Size Key - Hash Key First"]
            )),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }
}
