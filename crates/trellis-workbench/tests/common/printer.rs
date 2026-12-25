//! A printer that is not one: Moonraker's interface on a port of this machine, as far as Trellis
//! uses it. It records every request and heats and moves nothing.

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::{Value, json};

/// The key it wants.
pub const KEY: &str = "stub-key-0123456789";

/// What it got.
#[derive(Debug, Clone, Default)]
pub struct Got {
    pub method: String,
    pub target: String,
    pub key: String,
    pub body: String,
}

impl Got {
    /// Whether it would do something.
    pub fn acts(&self) -> bool {
        self.method != "GET"
    }
}

/// How it behaves.
#[derive(Debug, Clone, Default)]
pub enum Mood {
    #[default]
    Well,
    /// Takes the request and says nothing.
    Silent,
    /// Answers everything that acts with this.
    ActsSay(String),
    /// Answers everything with this.
    Says(String),
    /// Klipper stops a move's script at the move itself, so relative mode stays on. Whether the
    /// mode can be put back.
    MovesFail(bool),
    /// The firmware is off: only Moonraker's own files answer.
    NoFirmware,
}

#[derive(Debug, Default)]
pub struct Inner {
    pub status: Value,
    pub files: BTreeMap<String, (Vec<u8>, f64)>,
    pub got: Vec<Got>,
    pub mood: Mood,
    pub macros: Vec<String>,
}

/// The stub. Its thread ends with the test program.
#[derive(Debug, Clone)]
pub struct Stub {
    pub address: SocketAddr,
    inner: Arc<Mutex<Inner>>,
}

fn decoded(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        if byte == b'%' {
            let hex: Vec<u8> = rest.by_ref().take(2).collect();
            let hex = String::from_utf8_lossy(&hex).into_owned();
            bytes.push(u8::from_str_radix(&hex, 16).unwrap_or(b'?'));
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn ok(body: &str) -> Vec<u8> {
    let length = body.len();
    format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n{body}").into_bytes()
}

fn error(message: &str) -> Vec<u8> {
    let body = json!({ "error": { "message": message } }).to_string();
    let length = body.len();
    format!("HTTP/1.1 400 Bad Request\r\nContent-Length: {length}\r\n\r\n{body}").into_bytes()
}

fn missing() -> Vec<u8> {
    b"HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\n\r\n{}".to_vec()
}

impl Inner {
    /// What a script does if moves fail, or nothing if the script is not about that.
    fn failing(&mut self, got: &Got, settles: bool) -> Option<Vec<u8>> {
        let absolute = self
            .status
            .pointer_mut("/gcode_move/absolute_coordinates")?;
        if got.body.contains("G91") {
            *absolute = json!(false);
            return Some(error("Move out of range"));
        }
        if got.body.contains("RESTORE_GCODE_STATE") {
            *absolute = json!(settles);
        }
        None
    }

    fn answer(&mut self, got: &Got) -> Vec<u8> {
        let result = |value: &Value| ok(&json!({ "result": value }).to_string());
        if got.key != KEY {
            return b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\n\r\n{}".to_vec();
        }
        let (path, query) = got.target.split_once('?').unwrap_or((&got.target, ""));
        let named = decoded(query.strip_prefix("filename=").unwrap_or_default());
        match path {
            "/printer/objects/query" => result(&json!({ "status": self.status })),
            "/printer/objects/list" => {
                let macros = self.macros.iter().map(|name| format!("gcode_macro {name}"));
                let objects = macros.chain(["webhooks".to_owned(), "output_pin x".to_owned()]);
                result(&json!({ "objects": objects.collect::<Vec<_>>() }))
            }
            "/server/files/list" => {
                let files = self.files.iter().map(|(name, (bytes, date))| {
                    json!({ "path": name, "size": bytes.len(), "modified": date,
                            "permissions": "rw" })
                });
                result(&files.collect())
            }
            "/server/files/metadata" => self.files.get(&named).map_or_else(missing, |file| {
                result(&json!({
                    "size": file.0.len(), "modified": file.1, "estimated_time": 8100.0,
                    "slicer": "Stub", "filename": named
                }))
            }),
            "/server/history/list" => result(&json!({ "count": 1, "jobs": [{
                "filename": "old.gcode", "status": "completed",
                "start_time": 1_700_000_000.0, "print_duration": 3600.0
            }] })),
            "/server/files/upload" => {
                let part = |after: &str, end: &str| {
                    let (_, rest) = got.body.split_once(after)?;
                    rest.split_once(end).map(|(part, _)| part.to_owned())
                };
                let folder = part("name=\"path\"\r\n\r\n", "\r\n").unwrap_or_default();
                let name = part("filename=\"", "\"").unwrap_or_default();
                let content = part("octet-stream\r\n\r\n", "\r\n--trellis-").unwrap_or_default();
                let path = format!("{folder}/{name}");
                self.files.insert(path, (content.into_bytes(), 2.0));
                let body = json!({ "item": {}, "print_started": false });
                ok(&body.to_string())
            }
            _ => {
                let file = path.strip_prefix("/server/files/gcodes/").map(decoded);
                match file {
                    Some(file) => self
                        .files
                        .get(&file)
                        .map_or_else(missing, |(bytes, _)| ok(&String::from_utf8_lossy(bytes))),
                    None => result(&json!("ok")),
                }
            }
        }
    }
}

fn read(stream: &TcpStream) -> std::io::Result<Got> {
    let mut lines = BufReader::new(stream);
    let mut got = Got::default();
    let mut length = 0;
    let mut first = String::new();
    lines.read_line(&mut first)?;
    let mut words = first.split_whitespace().map(str::to_owned);
    got.method = words.next().unwrap_or_default();
    got.target = words.next().unwrap_or_default();
    loop {
        let mut line = String::new();
        lines.read_line(&mut line)?;
        let Some((name, value)) = line.trim_end().split_once(": ") else {
            break;
        };
        match name {
            "Content-Length" => length = value.parse().unwrap_or(0),
            "X-Api-Key" => value.clone_into(&mut got.key),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    lines.read_exact(&mut body)?;
    got.body = String::from_utf8_lossy(&body).into_owned();
    Ok(got)
}

impl Stub {
    /// One that is ready, homed and idle.
    pub fn start() -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let inner = Inner {
            status: json!({
                "webhooks": { "state": "ready", "state_message": "Printer is ready" },
                "print_stats": { "state": "standby", "filename": "", "print_duration": 0.0 },
                "virtual_sdcard": { "progress": 0.0 },
                "gcode_move": { "absolute_coordinates": true },
                "extruder": { "temperature": 21.3, "target": 0.0 },
                "heater_bed": { "temperature": 20.9, "target": 0.0 },
                "toolhead": {
                    "position": [60.0, 60.0, 20.0, 0.0], "homed_axes": "xyz",
                    "axis_minimum": [0.0, 0.0, -5.0, 0.0],
                    "axis_maximum": [120.0, 120.0, 118.0, 0.0]
                }
            }),
            macros: ["Print_Start", "PRINT_END"].map(str::to_owned).to_vec(),
            ..Inner::default()
        };
        let stub = Self {
            address: listener.local_addr()?,
            inner: Arc::new(Mutex::new(inner)),
        };
        let shared = stub.clone();
        std::thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                let stub = shared.clone();
                std::thread::spawn(move || stub.serve(&stream));
            }
        });
        Ok(stub)
    }

    fn serve(&self, mut stream: &TcpStream) {
        let Ok(got) = read(stream) else { return };
        let answer = {
            let mut inner = self.lock();
            inner.got.push(got.clone());
            match inner.mood.clone() {
                Mood::Silent => None,
                Mood::Says(raw) => Some(raw.into_bytes()),
                Mood::ActsSay(raw) if got.acts() => Some(raw.into_bytes()),
                Mood::NoFirmware if got.target.starts_with("/printer/") => {
                    Some(error("Klippy Host not connected"))
                }
                Mood::MovesFail(settles) => {
                    let failed = inner.failing(&got, settles);
                    failed.or_else(|| Some(inner.answer(&got)))
                }
                Mood::Well | Mood::ActsSay(_) | Mood::NoFirmware => Some(inner.answer(&got)),
            }
        };
        if let Some(answer) = answer {
            let _ = stream.write_all(&answer);
        } else {
            // Until the other side gives up.
            let _ = stream.read(&mut [0]);
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sets the field at `pointer` of its status.
    pub fn set(&self, pointer: &str, value: Value) {
        if let Some(field) = self.lock().status.pointer_mut(pointer) {
            *field = value;
        }
    }

    pub fn put(&self, name: &str, content: &str, date: f64) {
        let file = (content.as_bytes().to_vec(), date);
        self.lock().files.insert(name.to_owned(), file);
    }

    /// What it was asked to do, not what it was only asked.
    pub fn acts(&self) -> Vec<Got> {
        let inner = self.lock();
        inner.got.iter().filter(|got| got.acts()).cloned().collect()
    }
}
