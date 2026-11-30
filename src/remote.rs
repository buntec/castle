//! `castle replicate HOST:PATH`: replicate to a store on another machine,
//! through the system `ssh` (so `~/.ssh/config`, keys and agents apply).
//!
//! `castle` on the other machine does all the writing: this end runs
//! `ssh HOST castle replicate-receive PATH`, and the castle there replicates
//! into its own store from this one, which this end serves over the
//! connection ([`serve`], [`Peer`]). So the destination is written exactly as
//! by a local `replicate`, in the same order, under its own exclusive lock.
//!
//! The protocol runs over the remote castle's stdin and stdout: JSON lines,
//! each request from it answered by one line from here, except that blobs
//! follow their header line as raw bytes. Its stderr comes back here: messages
//! are printed, its progress bars drawn (`progress::Remote`).
//!
//! | request (`op`)         | answer                                          |
//! |------------------------|-------------------------------------------------|
//! | `hello`                | `hello`: protocol, castle version, store format |
//! | `records`              | every log record with its log file's name      |
//! | `ocr_hashes`           | blobs that have kept OCR text                   |
//! | `sizes`, `ocr`         | for each hash: size or text, null if none       |
//! | `blobs`                | for each hash: `{"size": n}` and n bytes        |
//! | `done`                 | none; the connection ends                       |

use std::cell::RefCell;
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::log::Record;
use crate::progress;
use crate::replicate::Source;
use crate::store::{self, Store};

/// Raised whenever the messages change; both ends must speak the same one.
const PROTOCOL: u32 = 1;
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A store on another machine, `HOST:PATH` as for `scp`.
#[derive(Debug, PartialEq)]
pub struct Target {
    pub host: String,
    pub path: String,
}

impl Target {
    /// `HOST:PATH` if `to` is one: a colon before any slash, as `scp` has it.
    /// Write `./a:b` for a local path with a colon.
    pub fn parse(to: &Path) -> Result<Option<Target>> {
        let Some(to) = to.to_str() else {
            return Ok(None);
        };
        let Some((host, path)) = to.split_once(':') else {
            return Ok(None);
        };
        if host.is_empty() || host.contains('/') {
            return Ok(None);
        }
        if host.starts_with('-') {
            bail!("{host:?} is not a host name");
        }
        if path.is_empty() {
            bail!("give the path of the store on {host}: {host}:PATH");
        }
        Ok(Some(Target {
            host: host.to_string(),
            path: path.to_string(),
        }))
    }
}

/// Quote `s` for the shell on the other machine, keeping a leading `~/`
/// unquoted so that it still means the home directory there.
fn quote(s: &str) -> String {
    let (home, rest) = match s.strip_prefix("~/") {
        Some(rest) => ("~/", rest),
        None if s == "~" => return s.to_string(),
        None => ("", s),
    };
    format!("{home}'{}'", rest.replace('\'', r"'\''"))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    Hello { protocol: u32, version: String },
    Records,
    OcrHashes,
    Sizes { hashes: Vec<String> },
    Ocr { hashes: Vec<String> },
    Blobs { hashes: Vec<String> },
    Done,
}

#[derive(Debug, Serialize, Deserialize)]
struct Hello {
    protocol: u32,
    version: String,
    /// The source store's format.
    format: u64,
    /// The source store, for messages.
    name: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct BlobHeader {
    size: Option<u64>,
}

/// One line, without its newline; None at the end of the input. A line
/// without its newline was cut off.
fn read_line(input: &mut dyn BufRead) -> Result<Option<String>> {
    let mut line = String::new();
    if input.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    if line.pop() != Some('\n') {
        bail!("the connection broke off");
    }
    Ok(Some(line))
}

fn send(output: &mut dyn Write, message: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut *output, message)?;
    output.write_all(b"\n")?;
    Ok(())
}

/// How serving ended.
#[derive(Debug, PartialEq)]
pub enum Served {
    /// The other end replicated and said so.
    Done,
    /// It never said hello: no castle started there, or one that does not
    /// know this protocol. Holds the first thing it said instead, if any.
    NoHello(Option<String>),
    /// It went away before it was done (it failed, or was interrupted).
    Disconnected,
}

/// Answer the requests of `castle replicate-receive` on the other end, from
/// `source`. Call under `source`'s shared lock.
pub fn serve(source: &Store, input: &mut dyn BufRead, output: &mut dyn Write) -> Result<Served> {
    let Some(line) = read_line(input)? else {
        return Ok(Served::NoHello(None));
    };
    let Ok(Request::Hello { protocol, version }) = serde_json::from_str(&line) else {
        return Ok(Served::NoHello(Some(line)));
    };
    if protocol != PROTOCOL {
        bail!(
            "castle there is version {version} (replication protocol {protocol}), this one is \
             {VERSION} (protocol {PROTOCOL}); install the same castle version on both machines"
        );
    }
    send(
        output,
        &Hello {
            protocol: PROTOCOL,
            version: VERSION.to_string(),
            format: source.format()?,
            name: source.root().display().to_string(),
        },
    )?;
    output.flush()?;
    let hashes_ok = |hashes: &[String]| -> Result<()> {
        match hashes.iter().find(|h| !store::is_hash(h)) {
            Some(h) => bail!("castle there asked for {h:?}, which is not a blob hash"),
            None => Ok(()),
        }
    };
    loop {
        let Some(line) = read_line(input)? else {
            return Ok(Served::Disconnected);
        };
        let request: Request = serde_json::from_str(&line)
            .with_context(|| format!("unexpected message from castle there: {line:.80}"))?;
        match request {
            Request::Hello { .. } => bail!("castle there said hello twice"),
            Request::Records => send(output, &source.records()?)?,
            Request::OcrHashes => send(output, &source.ocr_hashes()?)?,
            Request::Sizes { hashes } => {
                hashes_ok(&hashes)?;
                send(output, &source.sizes(&hashes)?)?;
            }
            Request::Ocr { hashes } => {
                hashes_ok(&hashes)?;
                send(output, &source.ocr_texts(&hashes)?)?;
            }
            Request::Blobs { hashes } => {
                hashes_ok(&hashes)?;
                for h in &hashes {
                    send_blob(source, h, output)?;
                }
            }
            Request::Done => return Ok(Served::Done),
        }
        output.flush()?;
    }
}

fn send_blob(source: &Store, hash: &str, output: &mut dyn Write) -> Result<()> {
    let path = source.blob_path(hash);
    let file = match File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return send(output, &BlobHeader { size: None });
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let size = file.metadata()?.len();
    send(output, &BlobHeader { size: Some(size) })?;
    let sent = io::copy(&mut file.take(size), output)
        .with_context(|| format!("sending {}", path.display()))?;
    // The header promised `size` bytes: the other end cannot read on.
    if sent != size {
        bail!("{} shrank while being sent", path.display());
    }
    Ok(())
}

/// The source store, at the other end of stdin and stdout: what
/// `castle replicate-receive` replicates from.
pub struct Peer {
    io: RefCell<(Box<dyn BufRead>, Box<dyn Write>)>,
    name: String,
    /// Asked for once: the source is locked meanwhile.
    records: RefCell<Option<Vec<(String, Record)>>>,
}

impl Peer {
    /// The other end of stdin and stdout, which [`serve`] answers.
    pub fn stdio() -> Result<Peer> {
        Peer::connect(
            Box::new(BufReader::new(io::stdin())),
            Box::new(BufWriter::new(io::stdout())),
        )
    }

    pub fn connect(input: Box<dyn BufRead>, output: Box<dyn Write>) -> Result<Peer> {
        let mut peer = Peer {
            io: RefCell::new((input, output)),
            name: "the source".to_string(),
            records: RefCell::new(None),
        };
        let hello: Hello = peer.call(&Request::Hello {
            protocol: PROTOCOL,
            version: VERSION.to_string(),
        })?;
        if hello.protocol != PROTOCOL {
            bail!(
                "the source's castle is version {} (replication protocol {}), this one is \
                 {VERSION} (protocol {PROTOCOL}); install the same castle version on both machines",
                hello.version,
                hello.protocol
            );
        }
        if hello.format > store::FORMAT_MAX {
            bail!(
                "the source store uses format {}; castle {VERSION} here supports formats up to {}. \
                 Upgrade castle here",
                hello.format,
                store::FORMAT_MAX
            );
        }
        peer.name = hello.name;
        Ok(peer)
    }

    /// Send a request.
    fn ask(&self, request: &Request) -> Result<()> {
        let mut io = self.io.borrow_mut();
        send(&mut io.1, request)?;
        io.1.flush().context("lost the connection to the source")
    }

    /// The next line of the answer, parsed.
    fn answer<T: DeserializeOwned>(&self) -> Result<T> {
        let mut io = self.io.borrow_mut();
        let Some(line) = read_line(&mut io.0)? else {
            bail!("lost the connection to the source");
        };
        serde_json::from_str(&line)
            .with_context(|| format!("unexpected answer from the source: {line:.80}"))
    }

    fn call<T: DeserializeOwned>(&self, request: &Request) -> Result<T> {
        self.ask(request)?;
        self.answer()
    }

    /// Tell the source that replicating is done, so it ends successfully.
    pub fn done(&self) -> Result<()> {
        self.ask(&Request::Done)
    }
}

impl Source for Peer {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn records(&self) -> Result<Vec<(String, Record)>> {
        if let Some(records) = &*self.records.borrow() {
            return Ok(records.clone());
        }
        let records: Vec<(String, Record)> = self.call(&Request::Records)?;
        *self.records.borrow_mut() = Some(records.clone());
        Ok(records)
    }

    fn ocr_hashes(&self) -> Result<HashSet<String>> {
        self.call(&Request::OcrHashes)
    }

    fn sizes(&self, hashes: &[String]) -> Result<Vec<Option<u64>>> {
        let sizes: Vec<Option<u64>> = self.call(&Request::Sizes {
            hashes: hashes.to_vec(),
        })?;
        if sizes.len() != hashes.len() {
            bail!("the source answered for the wrong number of blobs");
        }
        Ok(sizes)
    }

    fn ocr_texts(&self, hashes: &[String]) -> Result<Vec<Option<String>>> {
        let texts: Vec<Option<String>> = self.call(&Request::Ocr {
            hashes: hashes.to_vec(),
        })?;
        if texts.len() != hashes.len() {
            bail!("the source answered for the wrong number of blobs");
        }
        Ok(texts)
    }

    fn copy_blobs(&self, hashes: &[String], dest: &Store, done: &mut dyn FnMut(u64)) -> Result<()> {
        if hashes.is_empty() {
            return Ok(());
        }
        // All at once: they come back to back, without a round trip each.
        self.ask(&Request::Blobs {
            hashes: hashes.to_vec(),
        })?;
        for h in hashes {
            let BlobHeader { size } = self.answer()?;
            let Some(size) = size else {
                bail!("{} no longer has blob {}", self.name, &h[..12]);
            };
            let mut io = self.io.borrow_mut();
            let mut body = Counted {
                inner: (&mut io.0).take(size),
                done: &mut *done,
            };
            // A blob cut short (the connection broke) or damaged on the way
            // does not hash right, so it never gets into the store.
            dest.put_from(&mut body, h)
                .with_context(|| format!("copying blob {}", &h[..12]))?;
            // Whatever `put_from` did not read (the store had it already).
            io::copy(&mut body, &mut io::sink())?;
            if body.inner.limit() > 0 {
                bail!("lost the connection to the source");
            }
        }
        Ok(())
    }
}

/// Reads on from `inner`, telling `done` how much it read.
struct Counted<'a, R> {
    inner: R,
    done: &'a mut dyn FnMut(u64),
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        (self.done)(n as u64);
        Ok(n)
    }
}

/// Replicate `source` to `target` through `ssh`, running `castle` (the
/// command `castle` there) on the other machine. Call under `source`'s
/// shared lock.
pub fn push(source: &Store, target: &Target, castle: &str, dry_run: bool) -> Result<()> {
    let mut command = format!("{} replicate-receive", quote(castle));
    if dry_run {
        command.push_str(" --dry-run");
    }
    command.push_str(" -- ");
    command.push_str(&quote(&target.path));
    let mut child = Command::new("ssh")
        .arg("--")
        .arg(&target.host)
        .arg(&command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("running ssh")?;
    let stderr = child.stderr.take().expect("piped");
    // Prints what castle there says, and draws its bars; keeps the messages.
    let printer = std::thread::spawn(move || {
        let mut remote = progress::Remote::default();
        let mut kept = Vec::new();
        for line in BufReader::new(stderr).split(b'\n') {
            let Ok(line) = line else { break };
            if let Some(line) = remote.line(&String::from_utf8_lossy(&line)) {
                kept.push(line.to_string());
            }
        }
        kept
    });
    let mut input = BufReader::new(child.stdout.take().expect("piped"));
    let mut output = BufWriter::new(child.stdin.take().expect("piped"));
    let served = serve(source, &mut input, &mut output);
    // Hang up, so that castle there stops if this end failed.
    drop(output);
    drop(input);
    let status = child.wait().context("waiting for ssh")?;
    let said = printer.join().unwrap_or_default();
    let served = match served {
        // It went away while being answered.
        Err(e) if is_broken_pipe(&e) => Served::Disconnected,
        other => other?,
    };
    explain(target, castle, served, status, &said)
}

fn is_broken_pipe(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
    })
}

/// Turn how serving ended into a result with a clear message.
fn explain(
    target: &Target,
    castle: &str,
    served: Served,
    status: ExitStatus,
    said: &[String],
) -> Result<()> {
    let host = &target.host;
    match served {
        Served::Done if status.success() => Ok(()),
        Served::Done | Served::Disconnected => bail!(
            "replicating to {host}:{} failed ({status}; see the messages above). \
             Running it again copies only what is still missing",
            target.path
        ),
        Served::NoHello(first) => {
            let code = status.code();
            if code == Some(127) || code == Some(126) {
                bail!(
                    "could not run `{castle}` on {host}: install castle there, or give its \
                     path with --remote-castle (ssh does not read ~/.profile)"
                );
            }
            if said.iter().any(|l| l.contains("replicate-receive")) {
                bail!(
                    "castle on {host} is too old to replicate over SSH; install castle {VERSION} \
                     there"
                );
            }
            if code == Some(255) {
                bail!("ssh to {host} failed; see its message above");
            }
            if let Some(first) = first {
                bail!(
                    "`{castle}` on {host} said {first:.80?} instead of starting to replicate; \
                     is it castle, and does a shell startup file there print something?"
                );
            }
            bail!("castle on {host} did not start replicating ({status})")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::ingest::ingest;
    use crate::ingest::tests::{opts, setup};
    use crate::replicate;

    #[test]
    fn targets_are_told_from_local_paths() {
        let t = |s: &str| Target::parse(Path::new(s)).unwrap();
        assert_eq!(
            t("user@host:/srv/castle"),
            Some(Target {
                host: "user@host".into(),
                path: "/srv/castle".into()
            })
        );
        assert_eq!(t("nas:backup").unwrap().path, "backup");
        assert_eq!(t("/Volumes/a:b"), None);
        assert_eq!(t("./a:b"), None);
        assert_eq!(t("plain"), None);
        assert_eq!(t(":x"), None);
        assert!(Target::parse(Path::new("-oProxyCommand=x:y")).is_err());
        assert!(Target::parse(Path::new("host:")).is_err());
    }

    #[test]
    fn quoting_keeps_the_home_directory() {
        assert_eq!(quote("/a b/it's"), r"'/a b/it'\''s'");
        assert_eq!(quote("~/castle store"), "~/'castle store'");
        assert_eq!(quote("~"), "~");
        assert_eq!(quote("x~/y"), "'x~/y'");
    }

    /// Serve `source` on a thread, and replicate it to `dest` as
    /// `replicate-receive` does, through pipes. `cut` breaks the connection
    /// after that many bytes from the source. Returns what each end got and
    /// how many bytes the source sent.
    fn over_pipes(source: &Store, dest: &Store, cut: u64) -> (Result<()>, Result<Served>, u64) {
        let (to_peer_r, to_peer_w) = io::pipe().unwrap();
        let (to_source_r, to_source_w) = io::pipe().unwrap();
        std::thread::scope(|s| {
            let server = s.spawn(move || {
                let mut input = BufReader::new(to_source_r);
                let mut output = Cut(to_peer_w, cut, 0);
                let served = serve(source, &mut input, &mut output);
                let sent = output.2;
                drop(output);
                // As ssh would: what the peer still sends is dropped.
                io::copy(&mut input, &mut io::sink()).unwrap();
                (served, sent)
            });
            let result = (|| {
                let peer =
                    Peer::connect(Box::new(BufReader::new(to_peer_r)), Box::new(to_source_w))?;
                let mut conn = db::open(&dest.index_path())?;
                replicate::run(&peer, dest, &mut conn)?;
                peer.done()
            })();
            let (served, sent) = server.join().unwrap();
            (result, served, sent)
        })
    }

    /// Writes the first `.1` bytes, then fails, as a connection breaking
    /// does. Counts what it wrote in `.2`.
    struct Cut<W>(W, u64, u64);

    impl<W: Write> Write for Cut<W> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let left = self.1 - self.2;
            if left == 0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let n = buf.len().min(left as usize);
            let n = self.0.write(&buf[..n])?;
            self.2 += n as u64;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }

    #[test]
    fn a_source_store_of_a_newer_format_is_refused() {
        let hello = format!(
            "{}\n",
            serde_json::json!({"protocol": PROTOCOL, "version": "9.0.0", "format": 99, "name": "x"})
        );
        let err = Peer::connect(Box::new(io::Cursor::new(hello)), Box::new(io::sink()))
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("uses format 99"), "{err}");
    }

    #[test]
    fn replicates_over_the_protocol_as_locally() {
        let (dir, a, mut ca) = setup("remote-protocol");
        ingest(&a, &mut ca, &[dir.join("src")], &opts()).unwrap();
        let b = Store::open_or_create(&dir.join("b")).unwrap();
        let (result, served, _) = over_pipes(&a, &b, u64::MAX);
        result.unwrap();
        assert_eq!(served.unwrap(), Served::Done);
        assert_eq!(b.list_blobs().unwrap().blobs, a.list_blobs().unwrap().blobs);
        let c = Store::open_or_create(&dir.join("c")).unwrap();
        let mut cc = db::open(&c.index_path()).unwrap();
        replicate::run(&a, &c, &mut cc).unwrap();
        let cb = db::open(&b.index_path()).unwrap();
        assert_eq!(
            crate::maintenance::tests::snapshot(&cb),
            crate::maintenance::tests::snapshot(&cc)
        );
        assert_eq!(
            crate::maintenance::verify(&b, &cb, true)
                .unwrap()
                .problems(),
            0
        );
        // Nothing more to copy.
        let (result, served, _) = over_pipes(&a, &b, u64::MAX);
        result.unwrap();
        assert_eq!(served.unwrap(), Served::Done);
    }

    #[test]
    fn a_transfer_cut_anywhere_leaves_no_partial_blob_and_resumes() {
        let (dir, a, mut ca) = setup("remote-cut");
        ingest(&a, &mut ca, &[dir.join("src")], &opts()).unwrap();
        let blobs = a.list_blobs().unwrap().blobs;
        let full = Store::open_or_create(&dir.join("full")).unwrap();
        let (_, _, total) = over_pipes(&a, &full, u64::MAX);
        // Spread over everything sent, and every byte of the last part,
        // where the blobs are.
        let cuts = (0..total)
            .step_by((total / 20).max(1) as usize)
            .chain(total.saturating_sub(48)..total);
        for (i, cut) in cuts.enumerate() {
            let b = Store::open_or_create(&dir.join(format!("b{i}"))).unwrap();
            let (result, served, _) = over_pipes(&a, &b, cut);
            assert!(result.is_err(), "cut at {cut}");
            assert!(!matches!(served, Ok(Served::Done)), "cut at {cut}");
            // Whatever got there is whole; the log names none of it yet.
            for h in b.list_blobs().unwrap().blobs {
                assert_eq!(store::hash_file(&b.blob_path(&h)).unwrap(), h);
            }
            assert!(crate::log::read_all(&b).unwrap().is_empty(), "cut at {cut}");
            let tmp = b.tmp_path();
            assert_eq!(std::fs::read_dir(tmp.parent().unwrap()).unwrap().count(), 0);

            let (result, served, _) = over_pipes(&a, &b, u64::MAX);
            result.unwrap();
            assert_eq!(served.unwrap(), Served::Done);
            assert_eq!(b.list_blobs().unwrap().blobs, blobs);
            let cb = db::open(&b.index_path()).unwrap();
            assert_eq!(
                crate::maintenance::verify(&b, &cb, true)
                    .unwrap()
                    .problems(),
                0
            );
        }
    }
}
