//! Read-only Docker Engine client. Each request owns its socket and a bounded
//! channel. Dropping the receiver interrupts even an idle follow request.
use super::Container;
use serde_json::Value;
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::Duration,
};

#[derive(Clone, PartialEq)]
pub(super) struct Endpoint {
    pub name: String,
    path: PathBuf,
    version: String,
}

fn json_file(path: &Path) -> Option<Value> {
    serde_json::from_reader(fs::File::open(path).ok()?.take(1024 * 1024)).ok()
}

fn local(host: &str) -> io::Result<PathBuf> {
    let path = PathBuf::from(host.strip_prefix("unix://").unwrap_or(host));
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(io::Error::other(
            "Нужен локальный Unix-сокет · проверьте docker.socket",
        ))
    }
}

fn socket(config: Option<&str>) -> io::Result<(String, PathBuf)> {
    if let Some(path) = config {
        return Ok(("docker.socket".into(), local(path)?));
    }
    let home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let dir = env::var_os("DOCKER_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".docker"));
    let var = |key| env::var(key).ok().filter(|v| !v.is_empty());
    let context = if let Some(ctx) = var("DOCKER_CONTEXT") {
        ctx
    } else if let Some(host) = var("DOCKER_HOST") {
        return Ok(("DOCKER_HOST".into(), local(&host)?));
    } else {
        json_file(&dir.join("config.json"))
            .and_then(|v| v["currentContext"].as_str().map(str::to_owned))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "default".into())
    };
    if context != "default" {
        for entry in fs::read_dir(dir.join("contexts/meta"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if let Some(meta) = json_file(&entry.path().join("meta.json"))
                && meta["Name"] == context
            {
                return Ok((
                    context,
                    local(meta["Endpoints"]["docker"]["Host"].as_str().unwrap_or(""))?,
                ));
            }
        }
        if context == "desktop-linux" && home.is_absolute() {
            return Ok((context, home.join(".docker/run/docker.sock")));
        }
        return Err(io::Error::other(format!(
            "Контекст {context} не найден · проверьте docker.socket"
        )));
    }
    Ok((context, PathBuf::from("/var/run/docker.sock")))
}

#[derive(Default)]
struct Connection {
    stopped: bool,
    socket: Option<UnixStream>,
}
type Shared = Arc<Mutex<Connection>>;

pub(super) struct Request<T> {
    pub rx: Receiver<io::Result<T>>,
    connection: Shared,
}
impl<T: Send + 'static> Request<T> {
    fn start(
        work: impl FnOnce(&Shared, &SyncSender<io::Result<T>>) -> io::Result<()> + Send + 'static,
    ) -> Self {
        let connection = Shared::default();
        let handle = connection.clone();
        let (tx, rx) = mpsc::sync_channel(16);
        let result = thread::Builder::new().name("docker".into()).spawn(move || {
            if let Err(e) = work(&handle, &tx) {
                let _ = tx.send(Err(e));
            }
        });
        if let Err(e) = result {
            let (tx, rx) = mpsc::sync_channel(1);
            let _ = tx.send(Err(e));
            return Self { rx, connection };
        }
        Self { rx, connection }
    }
}
impl<T> Drop for Request<T> {
    fn drop(&mut self) {
        let mut state = self.connection.lock().unwrap();
        state.stopped = true;
        if let Some(sock) = state.socket.take() {
            let _ = sock.shutdown(Shutdown::Both);
        }
    }
}

impl Endpoint {
    fn get(&self, connection: &Shared, path: &str) -> io::Result<Body> {
        let socket = UnixStream::connect(&self.path)
            .map_err(|e| io::Error::other(format!("Docker недоступен · {} · {e}", self.name)))?;
        {
            let mut state = connection.lock().unwrap();
            if state.stopped {
                return Err(io::ErrorKind::Interrupted.into());
            }
            state.socket = Some(socket.try_clone()?);
        }
        get(socket, &format!("{}{path}", self.version))
    }

    fn discover(connection: &Shared, config: Option<&str>) -> io::Result<Self> {
        let (name, path) = socket(config)?;
        let mut endpoint = Self {
            name,
            path,
            version: String::new(),
        };
        let result: Value =
            serde_json::from_reader(endpoint.get(connection, "/version")?.take(64 * 1024))?;
        let minor = result["ApiVersion"]
            .as_str()
            .and_then(|v| v.strip_prefix("1."))
            .and_then(|n| n.parse::<u32>().ok())
            .filter(|n| *n >= 42)
            .ok_or_else(|| io::Error::other("Нужен Docker Engine API версии 1.42 или новее"))?;
        endpoint.version = format!("/v1.{minor}");
        Ok(endpoint)
    }
}

pub(super) type List = Request<(Endpoint, Vec<Container>)>;
pub(super) fn list(endpoint: Option<Endpoint>, config: Option<String>) -> List {
    Request::start(move |connection, tx| {
        let endpoint = match endpoint {
            Some(e) => e,
            None => Endpoint::discover(connection, config.as_deref())?,
        };
        let body = endpoint.get(connection, "/containers/json?all=1")?;
        let items: Vec<Container> =
            serde_json::from_reader(BufReader::new(body.take(8 * 1024 * 1024)))?;
        if items
            .iter()
            .any(|c| c.id.len() != 64 || !c.id.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(io::Error::other("Некорректный ID контейнера"));
        }
        let _ = tx.send(Ok((endpoint, items)));
        Ok(())
    })
}

pub(super) fn logs(endpoint: Endpoint, id: String, tail: usize, follow: bool) -> Request<String> {
    Request::start(move |connection, tx| {
        let body = endpoint.get(
            connection,
            &format!(
                "/containers/{id}/logs?stdout=1&stderr=1&tail={tail}&follow={}",
                u8::from(follow)
            ),
        )?;
        if follow {
            body.input.get_ref().set_read_timeout(None)?;
        }
        crate::runner::stream(LogStream { body, remaining: 0 }, |text| {
            tx.send(Ok(text)).is_ok()
        })
    })
}

struct Body {
    input: BufReader<UnixStream>,
    multiplexed: bool,
    chunked: bool,
    remaining: usize,
    first: bool,
}

fn invalid() -> io::Error {
    io::Error::other("Некорректный ответ Docker Engine")
}

fn get(mut socket: UnixStream, path: &str) -> io::Result<Body> {
    let timeout = Some(Duration::from_secs(5));
    socket.set_read_timeout(timeout)?;
    socket.set_write_timeout(timeout)?;
    write!(
        socket,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )?;
    let mut input = BufReader::new(socket);
    let mut raw = vec![];
    while !raw.ends_with(b"\r\n\r\n") {
        if raw.len() >= 16384
            || input
                .by_ref()
                .take((16384 - raw.len()) as u64)
                .read_until(b'\n', &mut raw)?
                == 0
        {
            return Err(invalid());
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut headers);
    if !response.parse(&raw).map_err(|_| invalid())?.is_complete() {
        return Err(invalid());
    }
    let header = |key: &str| {
        response
            .headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(key))
            .and_then(|h| std::str::from_utf8(h.value).ok())
            .map(str::trim)
    };
    let chunked = header("Transfer-Encoding").is_some_and(|s| s.eq_ignore_ascii_case("chunked"));
    let remaining = if chunked {
        0
    } else {
        header("Content-Length")
            .map(str::parse)
            .transpose()
            .map_err(|_| invalid())?
            .unwrap_or(usize::MAX)
    };
    let multiplexed = header("Content-Type")
        .is_some_and(|v| v.starts_with("application/vnd.docker.multiplexed-stream"));
    let body = Body {
        input,
        chunked,
        remaining,
        multiplexed,
        first: true,
    };
    let status = response.code.ok_or_else(invalid)?;
    if status != 200 {
        let mut buf = vec![];
        body.take(8192).read_to_end(&mut buf)?;
        let error = serde_json::from_slice::<Value>(&buf).unwrap_or_default();
        return Err(io::Error::other(format!(
            "Docker HTTP {status} · {}",
            error["message"].as_str().unwrap_or("ошибка запроса")
        )));
    }
    Ok(body)
}

impl Read for Body {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.chunked && self.remaining == 0 {
            if !self.first {
                let mut end = [0; 2];
                self.input.read_exact(&mut end)?;
                if end != *b"\r\n" {
                    return Err(invalid());
                }
            }
            self.first = false;
            let mut line = vec![];
            self.input
                .by_ref()
                .take(1024)
                .read_until(b'\n', &mut line)?;
            let httparse::Status::Complete((_, n)) =
                httparse::parse_chunk_size(&line).map_err(|_| invalid())?
            else {
                return Err(invalid());
            };
            self.remaining = n as usize;
            if n == 0 {
                self.chunked = false
            }
        }
        let size = self.remaining.min(out.len());
        if size == 0 {
            return Ok(0);
        }
        let n = self.input.read(&mut out[..size])?;
        if self.remaining != usize::MAX {
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.remaining -= n;
        }
        Ok(n)
    }
}

// A TTY returns raw bytes. Otherwise Docker interleaves stdout and stderr in
// frames with an eight-byte header, independently of HTTP chunk boundaries.
struct LogStream {
    body: Body,
    remaining: usize,
}
impl Read for LogStream {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if !self.body.multiplexed || out.is_empty() {
            return self.body.read(out);
        }
        while self.remaining == 0 {
            let mut header = [0; 8];
            if self.body.read(&mut header[..1])? == 0 {
                return Ok(0);
            }
            self.body.read_exact(&mut header[1..])?;
            if !matches!(header[0], 1..=3) || header[1..4] != [0; 3] {
                return Err(invalid());
            }
            self.remaining = u32::from_be_bytes(header[4..].try_into().unwrap()) as usize;
        }
        let size = out.len().min(self.remaining);
        let n = self.body.read(&mut out[..size])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.remaining -= n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(bytes: &[u8]) -> io::Result<Body> {
        let (client, mut server) = UnixStream::pair()?;
        server.write_all(bytes)?;
        server.shutdown(Shutdown::Write)?;
        let result = get(client, "/v1.51/containers/json?all=1");
        let mut req = vec![0; 256];
        let n = server.read(&mut req)?;
        assert!(req[..n].starts_with(b"GET /v1.51/containers/json?all=1 HTTP/1.1\r\n"));
        result
    }

    #[test]
    fn logs_decode_http_chunks_and_interleaved_streams() {
        let mut response=b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: application/vnd.docker.multiplexed-stream\r\n\r\n".to_vec();
        let mut wire = vec![];
        // Split a multibyte character across frames, then split the frame headers too.
        let text = "Привет\n".as_bytes();
        for (stream, bytes) in [(1, &text[..3]), (1, &text[3..]), (2, b"Error\n".as_slice())] {
            wire.extend([stream, 0, 0, 0]);
            wire.extend((bytes.len() as u32).to_be_bytes());
            wire.extend(bytes);
        }
        for chunk in wire.chunks(5) {
            write!(response, "{:x}\r\n", chunk.len()).unwrap();
            response.extend(chunk);
            response.extend(b"\r\n");
        }
        response.extend(b"0\r\n\r\n");
        let body = reply(&response).unwrap();
        let mut result = String::new();
        crate::runner::stream(LogStream { body, remaining: 0 }, |s| {
            result.push_str(&s);
            true
        })
        .unwrap();
        assert_eq!(result, "Привет\nError\n");
    }

    #[test]
    fn tty_errors_and_truncated_frames() {
        let body=reply(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nContent-Type: application/vnd.docker.raw-stream\r\n\r\ntest").unwrap();
        let mut raw = String::new();
        LogStream { body, remaining: 0 }
            .read_to_string(&mut raw)
            .unwrap();
        assert_eq!(raw, "test");
        let e = reply(b"HTTP/1.1 404 Not Found\r\n\r\n{\"message\":\"gone\"}")
            .err()
            .unwrap();
        assert!(e.to_string().contains("404") && e.to_string().contains("gone"));
        let body=reply(b"HTTP/1.1 200 OK\r\nContent-Type: application/vnd.docker.multiplexed-stream\r\n\r\n\x01\x00").unwrap();
        assert!(
            LogStream { body, remaining: 0 }
                .read_to_end(&mut vec![])
                .is_err()
        );
        assert!(local("ssh://remote").is_err());
        assert_eq!(
            local("unix:///tmp/test.sock").unwrap(),
            Path::new("/tmp/test.sock")
        );
    }

    #[test]
    fn dropping_live_request_interrupts_idle_reader() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let (tx, rx) = mpsc::channel();
        let request = Request::start(move |state, ready| {
            state.lock().unwrap().socket = Some(client.try_clone()?);
            ready.send(Ok(())).unwrap();
            let _ = client.read(&mut [0]);
            tx.send(()).unwrap();
            Ok(())
        });
        request
            .rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        drop(request);
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(server.read(&mut [0]).unwrap(), 0);
    }
}
