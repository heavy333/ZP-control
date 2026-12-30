use crate::media::{cancelled, Cancel, MIB};
use anyhow::{bail, ensure, Context, Result};
use reqwest::{
    blocking::{
        multipart::{Form, Part},
        Client, Response,
    },
    header::{HeaderMap, AUTHORIZATION, CONTENT_RANGE, RANGE},
    redirect::Policy,
    StatusCode,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
use url::Url;

pub fn origin(text: &str) -> Result<String> {
    let url = Url::parse(text.trim()).context("Enter a server address.")?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    ensure!(
        url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path() == "/"
            && (url.scheme() == "https" || local && url.scheme() == "http"),
        "Use an HTTPS origin without a path. HTTP is allowed only on localhost."
    );
    Ok(url.origin().ascii_serialization())
}
fn part(value: &str) -> Result<String> {
    ensure!(
        !value.is_empty()
            && value != "."
            && value != ".."
            && !value.contains(['\\', '/'])
            && !value.chars().any(|c| c.is_control()),
        "Invalid Zipline file identifier."
    );
    let mut url = Url::parse("https://zipline.invalid")?;
    url.path_segments_mut().unwrap().pop_if_empty().push(value);
    Ok(url.path()[1..].to_string())
}
pub fn mime(name: &Path) -> String {
    mime_guess::from_path(name)
        .first_or_octet_stream()
        .essence_str()
        .to_string()
}
pub fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.is_empty())
        .with_context(|| format!("Missing {k}"))
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub name: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Remote {
    pub id: String,
    pub name: String,
    pub url: String,
    pub raw: String,
    pub size: u64,
    pub kind: String,
    pub pending: bool,
    #[serde(default)]
    pub processing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "load_receipt")]
    pub video_receipt: Option<String>,
}

const PUBLICATION: &str = "x-zipline-publication";
const VIDEO_RECEIPT: &str = "x-zipline-video-receipt";

// Absence means legacy byte comparison. A malformed receipt must never become
// absence, nor turn an accepted POST into a failed upload that could be repeated.
fn receipt_header(headers: &HeaderMap) -> Option<String> {
    let all = headers.get_all(VIDEO_RECEIPT);
    let mut values = all.iter();
    let value = values.next()?;
    if values.next().is_some() {
        return Some(String::new());
    }
    Some(value.to_str().unwrap_or_default().to_owned())
}

// Only a missing field indicates an old record. An explicit null or wrong type
// must not discard the accepted upload or downgrade to legacy verification.
fn load_receipt<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    let value = Value::deserialize(input)?;
    Ok(Some(value.as_str().unwrap_or_default().to_owned()))
}

struct VideoReceipt {
    source_hash: [u8; 32],
    stored_size: u64,
    stored_hash: [u8; 32],
}

impl Remote {
    fn receipt(&self) -> Result<Option<VideoReceipt>> {
        let Some(value) = self.video_receipt.as_deref() else {
            return Ok(None);
        };
        let mut fields = value.split(':');
        ensure!(
            self.kind == "video/mp4"
                && !self.id.is_empty()
                && self.id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                && fields.next() == Some("v1")
                && fields.next() == Some(self.id.as_str())
                && (1..=100 * MIB).contains(&self.size)
                && fields.next() == Some(self.size.to_string().as_str()),
            "Video receipt does not match this upload."
        );
        let source_hash = parse_sha256(fields.next().unwrap_or_default())?;
        let size = fields.next().context("Missing stored video size.")?;
        let stored_size = size.parse::<u64>().context("Invalid stored video size.")?;
        ensure!(
            (1..=100 * MIB).contains(&stored_size) && stored_size.to_string() == size,
            "Invalid stored video size."
        );
        let stored_hash = parse_sha256(fields.next().unwrap_or_default())?;
        ensure!(fields.next().is_none(), "Unexpected video receipt fields.");
        Ok(Some(VideoReceipt { source_hash, stored_size, stored_hash }))
    }
}

fn parse_sha256(hex: &str) -> Result<[u8; 32]> {
    ensure!(
        hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')),
        "Invalid video receipt digest."
    );
    let mut hash = [0; 32];
    for (i, byte) in hash.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)?;
    }
    Ok(hash)
}

#[derive(Clone)]
pub struct Api {
    client: Client,
    pub server: String,
    pub cdn: String,
    token: String,
    pub chunk: u64,
}
pub struct StreamProgress<R> {
    pub input: R,
    pub start: u64,
    pub bytes: u64,
    pub total: u64,
    pub cancel: Cancel,
    pub progress: Arc<dyn Fn(f64) + Send + Sync>,
}
impl<R: Read> Read for StreamProgress<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("Canceled"));
        }
        let n = self.input.read(buffer)?;
        self.bytes += n as u64;
        (self.progress)((self.start + self.bytes) as f64 / self.total as f64);
        Ok(n)
    }
}
pub fn validate_response(res: Response) -> Result<Response> {
    let status = res.status();
    let msg = match status.as_u16() {
        401 => "Check your API token",
        403 => "Access denied",
        404 => "Not found",
        413 => "The server refused this size. Reduce the chunk size or compress the file",
        429 => "Upload rate limit reached",
        300..=399 => "Redirect refused. Use the final Zipline origin",
        _ => "Zipline request failed",
    };
    ensure!(status.is_success(), "{msg} ({status})");
    Ok(res)
}
fn parse(res: Response) -> Result<Value> {
    let res = validate_response(res)?;
    if res.status() == StatusCode::NO_CONTENT {
        return Ok(Value::Null);
    }
    Ok(serde_json::from_reader(res.take(16 * 1024 * 1024))
        .context("Expected Zipline JSON. Check your server address.")?)
}
impl Api {
    pub fn new(server: &str, cdn: &str, token: &str, chunk: u64) -> Result<Self> {
        let server = origin(server)?;
        let cdn = if cdn.trim().is_empty() {
            server.clone()
        } else {
            origin(cdn)?
        };
        let token = token.trim().to_owned();
        ensure!(
            !token.is_empty() && !token.chars().any(|x| x.is_control()),
            "Enter your API token."
        );
        let client = Client::builder()
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(12))
            .timeout(Duration::from_secs(35))
            .user_agent("ZiplineDesktop/0.1")
            .build()?;
        Ok(Self {
            client,
            server,
            cdn,
            token,
            chunk: chunk.clamp(1, 64) * MIB,
        })
    }
    pub fn identity(&self) -> Result<Account> {
        let response = parse(self.get("user").send()?)?;
        let a = response.get("user").unwrap_or(&response);
        Ok(Account {
            id: text(a, "id")?.into(),
            name: text(a, "username")?.into(),
        })
    }
    fn endpoint(&self, route: &str) -> String {
        format!("{}/api/{route}", self.server)
    }
    fn get(&self, route: &str) -> reqwest::blocking::RequestBuilder {
        self.client
            .get(self.endpoint(route))
            .header(AUTHORIZATION, &self.token)
    }
    pub fn stats(&self) -> Result<Value> {
        let v = parse(self.get("user/stats").send()?)?;
        Ok(
            json!({"storageUsed":v["storageUsed"],"filesUploaded":v["filesUploaded"],"favoriteFiles":v["favoriteFiles"],"views":v["views"]}),
        )
    }
    fn links(&self, f: &Value) -> Result<(String, String)> {
        let name = part(text(f, "name")?)?;
        let route = if let Some(url) = f["url"].as_str() {
            let u = Url::parse(&self.cdn)?.join(url)?;
            ensure!(matches!(u.scheme(), "http" | "https"), "Invalid file link.");
            u.path().to_string()
        } else {
            format!("/u/{name}")
        };
        Ok((
            format!("{}{route}", self.cdn),
            format!("{}/raw/{name}", self.cdn),
        ))
    }
    fn format(&self, f: &Value) -> Result<Value> {
        let id = text(f, "id")?;
        part(id)?;
        let (url, raw) = self.links(f)?;
        let name = text(f, "name")?;
        let game = f["originalName"].as_str()
            .filter(|_| f["type"].as_str().is_some_and(|kind| kind.starts_with("video/")))
            .and_then(crate::capture::game_from_name)
            .unwrap_or_default();
        Ok(
            json!({"id":format!("r-{id}"),"remoteId":id,"cloud":true,"name":f["originalName"].as_str().unwrap_or(name),
        "game":game,"stored":name,"type":f["type"],"size":f["size"],"favorite":f["favorite"],"created":f["createdAt"],"pending":f["pending"]==true,
        "thumb":f["thumbnail"]["path"],"views":f["views"],"limited":f["password"]==true||f["maxViews"].as_u64().unwrap_or(0)>0,
        "url":url,"raw":raw}),
        )
    }
    pub fn list(&self, params: &Value) -> Result<Value> {
        let page = params["page"].as_u64().unwrap_or(1).max(1);
        let mut req = self.get("user/files").query(&[
            ("page", page.to_string()),
            ("perpage", "60".into()),
            ("filter", "none".into()),
            ("sortBy", "createdAt".into()),
            ("order", "desc".into()),
        ]);
        if let Some(q) = params["search"].as_str().filter(|q| !q.is_empty()) {
            req = req.query(&[
                (
                    "searchField",
                    if params["field"] == "name" {
                        "name"
                    } else {
                        "originalName"
                    },
                ),
                ("searchQuery", q),
            ]);
        }
        if params["favorite"] == true {
            req = req.query(&[("favorite", "true")])
        }
        let r = parse(req.send()?)?;
        let items = r["page"]
            .as_array()
            .context("Unsupported Zipline response.")?
            .iter()
            .map(|f| self.format(f))
            .collect::<Result<Vec<_>>>()?;
        Ok(json!({"items":items,"total":r["total"],"pages":r["pages"]}))
    }
    pub fn change(&self, id: &str, op: &str, value: &Value) -> Result<Value> {
        let endpoint = self.endpoint(&format!("user/files/{}", part(id)?));
        let body = match op {
            "delete" => {
                validate_response(
                    self.client
                        .delete(endpoint)
                        .header(AUTHORIZATION, &self.token)
                        .send()?,
                )?;
                return Ok(json!(true));
            }
            "favorite" => json!({"favorite":value.as_bool().context("Select a favorite state.")?}),
            "rename" => json!({"originalName":value.as_str().context("Enter a name.")?.trim()}),
            _ => bail!("Unknown operation."),
        };
        let f = parse(
            self.client
                .patch(endpoint)
                .header(AUTHORIZATION, &self.token)
                .json(&body)
                .send()?,
        )?;
        self.format(&f)
    }
    pub(crate) fn video_for_delete(&self, id: &str, scope: &str) -> Result<Value> {
        let account = self.identity().context("Reconnect the original Zipline account.")?;
        ensure!(format!("{}|{}", self.server, account.id) == scope, "Zipline account changed.");
        let file = self.file_for_delete(id, &account.id)?;
        ensure!(text(&file, "type")?.starts_with("video/"), "Choose a video.");
        Ok(file)
    }

    pub(crate) fn file_for_delete(&self, id: &str, owner: &str) -> Result<Value> {
        let file = parse(self.get(&format!("user/files/{}", part(id)?)).send()?)?;
        ensure!(
            file["id"] == id
                && file["pending"] != true
                && file.get("userId").is_none_or(|value| value == owner),
            "Could not verify this Zipline file. Refresh Library."
        );
        self.format(&file)
    }

    pub(crate) fn delete_video(&self, id: &str) -> Result<()> {
        let response = self.client.delete(self.endpoint(&format!("user/files/{}", part(id)?)))
            .header(AUTHORIZATION, &self.token)
            .send()?;
        let status = response.status();
        let body = parse(response)?;
        ensure!(
            status == StatusCode::OK && body["id"] == id,
            "Zipline did not confirm deletion of this file."
        );
        Ok(())
    }

    pub fn raw(&self, id: &str, range: Option<&str>) -> Result<Response> {
        let mut req = self
            .get(&format!("user/files/{}/raw", part(id)?))
            .timeout(Duration::from_secs(3600));
        if let Some(r) = range {
            req = req.header(RANGE, r)
        }
        validate_response(req.send()?)
    }
    /// Keep the exact file we compared pinned until the caller rechecks cleanup eligibility.
    pub(crate) fn verify_saved_clip(
        &self,
        remote: &Remote,
        path: &Path,
        cancel: &Cancel,
    ) -> Result<File> {
        cancelled(cancel)?;
        ensure!(!remote.pending && !remote.processing && remote.size > 0, "Upload is incomplete.");
        // Manual deletion of a linked original requires a byte-for-byte match.
        let mut file = pin_clip(path)?;
        ensure!(file.metadata()?.len() == remote.size, "Clip size changed.");
        let response = self
            .raw(&remote.id, None)
            .map_err(|_| anyhow::anyhow!("Could not retrieve the uploaded clip."))?;
        require_full_clip(response.status(), response.headers(), response.content_length(), remote.size)?;
        compare_clip(&mut file, response, remote.size, cancel)?;
        Ok(file)
    }
    pub(crate) fn verify_recording_upload(
        &self,
        remote: &Remote,
        source_hash: &[u8; 32],
        cancel: &Cancel,
    ) -> Result<()> {
        cancelled(cancel)?;
        ensure!(
            !remote.pending && !remote.processing && remote.kind == "video/mp4" && remote.size > 0,
            "Upload is incomplete."
        );
        let receipt = remote.receipt()?;
        let stored_size = receipt.as_ref().map_or(remote.size, |proof| proof.stored_size);
        if let Some(proof) = &receipt {
            ensure!(
                proof.source_hash == *source_hash,
                "Video receipt does not match this upload."
            );
        }
        let response = self
            .raw(&remote.id, None)
            .map_err(|_| anyhow::anyhow!("Could not retrieve the uploaded clip."))?;
        require_full_clip(
            response.status(),
            response.headers(),
            response.content_length(),
            stored_size,
        )?;
        if let Some(proof) = receipt {
            check_digest(response, proof.stored_size, &proof.stored_hash, cancel)
                .context("Stored clip does not match the video receipt.")?;
        } else {
            check_digest(response, remote.size, source_hash, cancel)
                .context("Uploaded clip does not match the original recording.")?;
        }
        cancelled(cancel)
    }

    pub fn upload(
        &self,
        path: &Path,
        public_name: Option<&str>,
        cancel: &Cancel,
        progress: Arc<dyn Fn(f64) + Send + Sync>,
        mut retry: impl FnMut(bool),
    ) -> Result<Remote> {
        let initial = fs::metadata(path)?;
        let total = initial.len();
        ensure!(initial.is_file() && total > 0, "Choose a non-empty file.");
        let name = public_name.map(str::to_string).unwrap_or_else(|| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        });
        ensure!(
            !name.trim().is_empty() && !name.contains(['\n', '\r', '/', '\\']),
            "Invalid file name."
        );
        let mime = mime(path);
        let partial = total > self.chunk;
        let route = if partial { "upload/partial" } else { "upload" };
        let mut attempts = 0u32;
        'restart: loop {
            let mut start = 0;
            let mut token: Option<String> = None;
            loop {
                cancelled(cancel)?;
                let mut input = File::open(path)?;
                let info = input.metadata()?;
                ensure!(
                    info.len() == total && info.modified()? == initial.modified()?,
                    "File changed during upload. Wait until it is complete."
                );
                input.seek(SeekFrom::Start(start))?;
                let len = self.chunk.min(total - start);
                let end = start + len - 1;
                let last = end == total - 1;
                let reader = StreamProgress {
                    input: input.take(len),
                    start,
                    bytes: 0,
                    total,
                    cancel: cancel.clone(),
                    progress: progress.clone(),
                };
                let file = Part::reader_with_length(reader, len)
                    .file_name(if partial {
                        "blob".to_string()
                    } else {
                        name.clone()
                    })
                    .mime_str(&mime)?;
                let mut request = self
                    .client
                    .post(self.endpoint(route))
                    .timeout(Duration::from_secs(600))
                    .header(AUTHORIZATION, &self.token)
                    .header(PUBLICATION, "wait")
                    .header("x-zipline-original-name", "true");
                if partial {
                    request = request
                        .header(CONTENT_RANGE, format!("bytes {start}-{end}/{total}"))
                        .header("x-zipline-p-content-length", total)
                        .header("x-zipline-p-content-type", &mime)
                        .header(
                            "x-zipline-p-filename",
                            percent_encoding::utf8_percent_encode(
                                &name,
                                percent_encoding::NON_ALPHANUMERIC,
                            )
                            .to_string(),
                        )
                        .header("x-zipline-p-lastchunk", last.to_string());
                    if let Some(t) = token.take() {
                        request = request.header("x-zipline-p-token", t)
                    }
                }
                let response = request.multipart(Form::new().part("file", file)).send();
                cancelled(cancel)?;
                let again = match &response {
                    Ok(res) => {
                        res.status() == StatusCode::TOO_MANY_REQUESTS
                            || (!last && res.status().is_server_error())
                    }
                    Err(e) => !last || e.is_connect(),
                };
                if again && attempts < 2 {
                    attempts += 1;
                    retry(true);
                    for _ in 0..(attempts * 20) {
                        cancelled(cancel)?;
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    retry(false);
                    continue 'restart;
                }
                let response = response.context(if last {
                    "Upload unconfirmed. Check Cloud before retrying."
                } else {
                    "Could not send this chunk."
                })?;
                if last && response.status() == StatusCode::ACCEPTED
                    && response.headers().get(PUBLICATION).is_some_and(|s| s == "processing")
                {
                    return Self::awaiting_publication(&parse(response)?, total);
                }
                let video_receipt = if last { receipt_header(response.headers()) } else { None };
                let r = parse(response)?;
                if last {
                    let f = &r["files"][0];
                    let id = text(f, "id").context("No upload ID. Check Cloud before retrying.")?;
                    let (url, raw) = self.links(f)?;
                    let mut remote = Remote {
                        id: id.into(),
                        name: text(f, "name")?.into(),
                        url,
                        raw,
                        size: total,
                        kind: f["type"].as_str().unwrap_or(&mime).into(),
                        pending: f["pending"] == true,
                        processing: false,
                        video_receipt,
                    };
                    if remote.receipt().is_err() {
                        remote.video_receipt = Some(String::new());
                    }
                    return Ok(remote);
                }
                token = Some(
                    text(&r, "partialToken")
                        .context(
                            "Server did not return a continuation token. Check Zipline version.",
                        )?
                        .to_string(),
                );
                start += len;
            }
        }
    }
    /// A processing response acknowledges storage, without releasing a share link.
    /// Only the authenticated file endpoint on this same server can finish the job.
    fn awaiting_publication(reply: &Value, size: u64) -> Result<Remote> {
        let files = reply["processing"].as_array().context("Missing processing receipt.")?;
        ensure!(files.len() == 1, "Ambiguous processing receipt.");
        let id = text(&files[0], "id")?;
        part(id)?;
        let kind = text(&files[0], "type")?;
        ensure!(kind.starts_with("video/"), "Unexpected processing media type.");
        Ok(Remote {
            id: id.into(), name: String::new(), raw: String::new(), url: String::new(),
            kind: kind.into(), size, pending: false, processing: true, video_receipt: None,
        })
    }

    pub fn published(&self, remote: &Remote) -> Result<Option<Remote>> {
        ensure!(remote.processing, "This upload is not awaiting publication.");
        let response = self.get(&format!("user/files/{}", part(&remote.id)?))
            .header(PUBLICATION, "wait")
            .send()?;
        let status = response.status();
        let marker = response.headers().get(PUBLICATION).and_then(|v| v.to_str().ok());
        if status == StatusCode::ACCEPTED && marker == Some("processing") {
            return Ok(None);
        }
        ensure!(
            status == StatusCode::OK && marker == Some("ready"),
            "Publication unconfirmed. Retry to recheck this upload."
        );
        let receipt = receipt_header(response.headers());
        let file = parse(response)?;
        ensure!(file["id"] == remote.id && file["type"] == "video/mp4",
            "The published video did not match this upload.");
        let (url, raw) = self.links(&file)?;
        let mut ready = Remote {
            id: remote.id.clone(), name: text(&file, "name")?.into(),
            url, raw, size: remote.size, kind: "video/mp4".into(),
            pending: false, processing: false, video_receipt: receipt,
        };
        if ready.receipt().is_err() {
            ready.video_receipt = Some(String::new());
        }
        Ok(Some(ready))
    }

    pub fn assembled(&self, id: &str) -> Result<bool> {
        let rows = parse(self.get("user/files/incomplete").send()?)?;
        let row = rows
            .as_array()
            .context("Unexpected assembly status.")?
            .iter()
            .find(|r| r["metadata"]["file"]["id"] == id);
        match row.and_then(|r| r["status"].as_str()) {
            Some("FAILED") => bail!("Zipline could not assemble this upload."),
            Some("PENDING" | "PROCESSING") => Ok(false),
            _ => {
                let res = self.get(&format!("user/files/{}", part(id)?)).send()?;
                if res.status() == StatusCode::NOT_FOUND {
                    return Ok(false);
                }
                Ok(parse(res)?["id"] == id)
            }
        }
    }
    pub fn preview(&self, f: &Remote) -> Result<String> {
        let route = format!("user/files/{}", part(&f.id)?);
        let response = self.get(&format!("{route}/preview-status")).send()?;
        if !matches!(response.status().as_u16(), 404 | 405) {
            let v = parse(response)?;
            if let Some(
                s @ ("ready" | "processing" | "failed" | "direct" | "unavailable" | "unconfirmed"),
            ) = v["state"].as_str()
            {
                return Ok(s.to_owned());
            }
        }
        let item = parse(self.get(&route).send()?)?;
        Ok(
            if item["type"] == "video/mp4" && item["size"].as_u64().is_some_and(|s| s <= 100 * MIB)
            {
                if f.size > 100 * MIB || f.kind != "video/mp4" {
                    "published"
                } else {
                    "direct"
                }
            } else {
                "unconfirmed"
            }
            .to_owned(),
        )
    }
}

fn require_full_clip(
    status: StatusCode,
    headers: &HeaderMap,
    length: Option<u64>,
    expected: u64,
) -> Result<()> {
    ensure!(
        status == StatusCode::OK
            && !headers.contains_key(CONTENT_RANGE)
            && length.is_none_or(|n| n == expected),
        "Expected the full uploaded clip."
    );
    Ok(())
}

#[cfg(test)]
impl VideoReceipt {
    fn verify(
        &self,
        local: impl Read,
        cloud: impl Read,
        source_size: u64,
        cancel: &Cancel,
    ) -> Result<()> {
        check_digest(local, source_size, &self.source_hash, cancel)
            .context("Local clip does not match the video receipt.")?;
        check_digest(cloud, self.stored_size, &self.stored_hash, cancel)
            .context("Stored clip does not match the video receipt.")
    }
}

fn check_digest(
    mut input: impl Read,
    mut remaining: u64,
    expected: &[u8; 32],
    cancel: &Cancel,
) -> Result<()> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    loop {
        cancelled(cancel)?;
        let n = input
            .read(&mut buffer)
            .map_err(|_| anyhow::anyhow!("Could not read the clip."))?;
        cancelled(cancel)?;
        if n == 0 {
            ensure!(
                remaining == 0 && hash.finalize()[..] == expected[..],
                "Clip size or digest differs."
            );
            return Ok(());
        }
        ensure!(n as u64 <= remaining, "Clip is longer than expected.");
        hash.update(&buffer[..n]);
        remaining -= n as u64;
    }
}

pub(crate) fn upload_digest(
    file: &mut std::fs::File,
    cancel: &Cancel,
) -> Result<[u8; 32]> {
    cancelled(cancel)?;
    file.seek(SeekFrom::Start(0))?;
    let initial = file.metadata()?;
    ensure!(initial.is_file() && initial.len() > 0, "Choose a non-empty file.");
    let expected = initial.len();
    let mut remaining = expected;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    while remaining > 0 {
        cancelled(cancel)?;
        let len = remaining.min(buffer.len() as u64) as usize;
        let n = file
            .read(&mut buffer[..len])
            .context("Could not read the upload.")?;
        cancelled(cancel)?;
        ensure!(n > 0, "Upload changed while being read.");
        hash.update(&buffer[..n]);
        remaining -= n as u64;
    }
    let mut eof = [0; 1];
    ensure!(file.read(&mut eof)? == 0, "Upload changed while being read.");
    let final_metadata = file.metadata()?;
    ensure!(
        final_metadata.is_file()
            && final_metadata.len() == expected
            && final_metadata.modified()? == initial.modified()?,
        "Upload changed while being read."
    );
    cancelled(cancel)?;
    Ok(hash.finalize().into())
}

fn compare_clip(
    mut local: impl Read,
    mut cloud: impl Read,
    mut remaining: u64,
    cancel: &Cancel,
) -> Result<()> {
    let mut saved = vec![0; 128 * 1024];
    let mut received = vec![0; saved.len()];
    loop {
        cancelled(cancel)?;
        let n = cloud
            .read(&mut received)
            .map_err(|_| anyhow::anyhow!("Could not read the uploaded clip."))?;
        cancelled(cancel)?;
        if n == 0 {
            ensure!(
                remaining == 0 && local.read(&mut saved[..1])? == 0,
                "Clip sizes differ."
            );
            return cancelled(cancel);
        }
        ensure!(n as u64 <= remaining, "Uploaded clip is too long.");
        local.read_exact(&mut saved[..n])?;
        ensure!(saved[..n] == received[..n], "Clip contents differ.");
        remaining -= n as u64;
    }
}

#[cfg(windows)]
mod pinned {
    use super::*;
    use std::{
        ffi::c_void,
        mem::size_of,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    };

    const FILE_DISPOSITION_INFO: i32 = 4;
    // BY_HANDLE_FILE_INFORMATION. Each FILETIME is two DWORDs, aligned to four bytes.
    #[repr(C)]
    #[derive(Default)]
    struct HandleInfo {
        attributes: u32,
        creation_time: [u32; 2],
        access_time: [u32; 2],
        write_time: [u32; 2],
        volume_serial: u32,
        size_high: u32,
        size_low: u32,
        number_of_links: u32,
        index_high: u32,
        index_low: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(handle: *mut c_void, info: *mut HandleInfo) -> i32;
        fn SetFileInformationByHandle(
            handle: *mut c_void,
            class: i32,
            info: *const c_void,
            size: u32,
        ) -> i32;
    }

    pub(crate) fn saved_clip_identity(file: &File) -> Result<String> {
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        let mut info = HandleInfo::default();
        // SAFETY: the live file handle and writable BY_HANDLE_FILE_INFORMATION outlive the call.
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
        ensure!(
            ok != 0
                && info.number_of_links == 1
                && info.attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
                && (info.index_high != 0 || info.index_low != 0)
                && file.metadata()?.is_file(),
            "Could not confirm a regular clip file with a single link."
        );
        Ok(format!(
            "{:08x}-{:08x}{:08x}",
            info.volume_serial, info.index_high, info.index_low
        ))
    }

    pub(crate) fn pin_clip(path: &Path) -> Result<File> {
        const GENERIC_READ: u32 = 0x8000_0000;
        const DELETE: u32 = 0x0001_0000;
        const FILE_SHARE_READ: u32 = 1;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let file = File::options()
            .read(true)
            .access_mode(GENERIC_READ | DELETE)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        saved_clip_identity(&file)?;
        Ok(file)
    }

    pub(crate) fn remove_verified_clip(file: File) -> Result<()> {
        saved_clip_identity(&file)?;
        // FILE_DISPOSITION_INFO is a single Win32 BOOL. Delete on close, never reopen by path.
        let delete: i32 = 1;
        // SAFETY: the input buffer and verified handle both stay live through the call.
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FILE_DISPOSITION_INFO,
                std::ptr::from_ref(&delete).cast(),
                size_of::<i32>() as u32,
            )
        };
        ensure!(ok != 0, "Could not remove the verified local clip.");
        Ok(())
    }
}

#[cfg(windows)]
pub(crate) use pinned::{pin_clip, remove_verified_clip, saved_clip_identity};

#[cfg(not(windows))]
pub(crate) fn pin_clip(_: &Path) -> Result<File> {
    bail!("Verified clip cleanup requires Windows.")
}
#[cfg(unix)]
pub(crate) fn saved_clip_identity(file: &File) -> Result<String> {
    use std::os::unix::fs::MetadataExt;
    let info = file.metadata()?;
    ensure!(
        info.is_file() && info.nlink() == 1 && info.ino() != 0,
        "Could not confirm a regular clip file with a single link."
    );
    Ok(format!("{:x}-{:x}", info.dev(), info.ino()))
}
#[cfg(not(any(windows, unix)))]
pub(crate) fn saved_clip_identity(_: &File) -> Result<String> {
    bail!("Verified clip cleanup requires Windows.")
}
#[cfg(not(windows))]
pub(crate) fn remove_verified_clip(_: File) -> Result<()> {
    bail!("Verified clip cleanup requires Windows.")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Independent SHA-256 vectors for "abc" and "xyz!".
    const SOURCE: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const STORED: &str = "f674b179732bb8c3f3c684c4800674318b074c9eaa28e8e1a8fbbd6da9564344";

    #[test]
    fn processing_keeps_only_the_id_until_publication() {
        let reply = json!({"processing": [{
            "id": "accepted-id", "type": "video/mp4", "name": "source.mp4",
            "url": "https://example.test/unready"
        }]});
        let pending = Api::awaiting_publication(&reply, 420).unwrap();
        assert!(pending.processing && pending.url.is_empty() && pending.raw.is_empty());
        assert_eq!(pending.id, "accepted-id");
        assert_eq!(pending.size, 420);
        let serialized = serde_json::to_value(&pending).unwrap();
        assert_eq!(serde_json::from_value::<Remote>(serialized).unwrap(), pending);
        for bad in [
            json!({}), json!({"processing":[]}), json!({"processing":[{},{}]}),
            json!({"processing":[{"id":"id","type":"text/plain"}]}),
            json!({"processing":[{"id":"bad/path","type":"video/mp4"}]}),
        ] {
            assert!(Api::awaiting_publication(&bad, 420).is_err());
        }
    }

    fn clip_remote() -> Remote {
        Remote {
            id: "clip-1".into(),
            name: "test.mp4".into(),
            kind: "video/mp4".into(),
            url: String::new(),
            raw: String::new(),
            size: 3,
            pending: false,
            processing: false,
            video_receipt: Some(format!("v1:clip-1:3:{SOURCE}:4:{STORED}")),
        }
    }

    #[test]
    fn receipt_is_optional_but_must_be_single_and_canonical() -> Result<()> {
        let mut remote = clip_remote();
        let valid = remote.video_receipt.take().unwrap();
        let legacy = serde_json::to_value(&remote)?;
        assert!(legacy.get("video_receipt").is_none());
        assert_eq!(serde_json::from_value::<Remote>(legacy)?, remote);
        let mut headers = HeaderMap::new();
        assert_eq!(receipt_header(&headers), None);
        headers.append(VIDEO_RECEIPT, valid.parse()?);
        remote.video_receipt = receipt_header(&headers);
        assert!(remote.receipt()?.is_some());
        headers.append(VIDEO_RECEIPT, valid.parse()?);
        remote.video_receipt = receipt_header(&headers);
        assert!(remote.receipt().is_err());
        for malformed in [
            String::new(),
            valid.replace("v1:", "v2:"),
            valid.replace("clip-1", "other"),
            valid.replace(":3:", ":4:"),
            valid.replace(":3:", ":03:"),
            valid.replace(":4:", ":+4:"),
            valid.replace(":4:", ":04:"),
            valid.replace(":4:", ":0:"),
            valid.replace(":4:", ":104857601:"),
            valid.replace(SOURCE, &SOURCE.to_uppercase()),
            valid.replace(STORED, &STORED[..63]),
            valid.replace(STORED, &"g".repeat(64)),
            format!("{valid}:"),
            format!("{valid}, {valid}"),
        ] {
            remote.video_receipt = Some(malformed);
            assert!(remote.receipt().is_err());
        }
        for size in [0, 1, 100 * MIB, 100 * MIB + 1] {
            remote.size = size;
            remote.video_receipt = Some(format!("v1:clip-1:{size}:{SOURCE}:{size}:{STORED}"));
            assert_eq!(remote.receipt().is_ok(), size == 1 || size == 100 * MIB);
        }
        Ok(())
    }

    #[test]
    fn transformed_clip_requires_both_hashes_lengths_and_eofs() -> Result<()> {
        let cancel = Cancel::default();
        let remote: Remote = serde_json::from_slice(&serde_json::to_vec(&clip_remote())?)?;
        let proof = remote.receipt()?.unwrap();
        let verify = |local: &[u8], cloud: &[u8]| proof.verify(local, cloud, remote.size, &cancel);
        verify(b"abc", b"xyz!")?;
        for local in [&b"abz"[..], b"ab", b"abcd"] {
            assert!(verify(local, b"xyz!").is_err());
        }
        for cloud in [&b"xyzz"[..], b"xyz", b"xyz!!"] {
            assert!(verify(b"abc", cloud).is_err());
        }
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("read failed"))
            }
        }
        assert!(proof.verify(Broken, &b"xyz!"[..], 3, &cancel).is_err());
        assert!(proof.verify(&b"abc"[..], (&b"xyz!"[..]).chain(Broken), 3, &cancel).is_err());
        cancel.store(true, Ordering::Relaxed);
        assert!(verify(b"abc", b"xyz!").is_err());
        Ok(())
    }

    #[test]
    fn persisted_receipts_are_revalidated_before_cleanup() -> Result<()> {
        let mut saved = serde_json::to_value(clip_remote())?;
        saved["id"] = json!("other");
        assert!(serde_json::from_value::<Remote>(saved.clone())?.receipt().is_err());
        saved["id"] = json!("clip-1");
        for invalid in [Value::Null, json!(42), json!("v1:clip-1")] {
            saved["video_receipt"] = invalid;
            assert!(serde_json::from_value::<Remote>(saved.clone())?.receipt().is_err());
        }
        for (src, dst) in [(STORED, STORED), (SOURCE, SOURCE)] {
            saved["video_receipt"] = json!(format!("v1:clip-1:3:{src}:4:{dst}"));
            let proof = serde_json::from_value::<Remote>(saved.clone())?.receipt()?.unwrap();
            assert!(proof.verify(&b"abc"[..], &b"xyz!"[..], 3, &Cancel::default()).is_err());
        }
        Ok(())
    }

    #[test]
    fn upload_digest_starts_at_zero_and_rejects_empty_or_canceled_files() -> Result<()> {
        let path = std::env::temp_dir().join(format!(
            "zipline-upload-digest-{}-{}.mp4",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        fs::write(&path, b"abc")?;
        let result = (|| -> Result<()> {
            let mut file = File::open(&path)?;
            file.seek(SeekFrom::Start(2))?;
            assert_eq!(
                upload_digest(&mut file, &Cancel::default())?,
                parse_sha256(SOURCE)?
            );
            drop(file);

            fs::write(&path, b"")?;
            let mut empty = File::open(&path)?;
            assert!(upload_digest(&mut empty, &Cancel::default()).is_err());
            drop(empty);

            fs::write(&path, b"abc")?;
            let cancel = Cancel::default();
            cancel.store(true, Ordering::Relaxed);
            let mut file = File::open(&path)?;
            assert!(upload_digest(&mut file, &cancel).is_err());
            Ok(())
        })();
        fs::remove_file(&path)?;
        result
    }

    #[test]
    fn recording_verification_rejects_invalid_or_mismatched_receipts_offline() -> Result<()> {
        let api = Api::new("https://app.example.test", "", "test-only", 8)?;
        let source = parse_sha256(SOURCE)?;
        let cancel = Cancel::default();
        let mut remote = clip_remote();
        remote.pending = true;
        assert!(api.verify_recording_upload(&remote, &source, &cancel).is_err());

        remote = clip_remote();
        remote.kind = "video/webm".into();
        assert!(api.verify_recording_upload(&remote, &source, &cancel).is_err());

        remote = clip_remote();
        remote.video_receipt = Some(String::new());
        assert!(api.verify_recording_upload(&remote, &source, &cancel).is_err());

        remote = clip_remote();
        assert!(api
            .verify_recording_upload(&remote, &parse_sha256(STORED)?, &cancel)
            .is_err());
        Ok(())
    }

    #[test]
    fn raw_verification_rejects_partial_responses() -> Result<()> {
        let mut headers = HeaderMap::new();
        require_full_clip(StatusCode::OK, &headers, None, 4)?;
        require_full_clip(StatusCode::OK, &headers, Some(4), 4)?;
        assert!(require_full_clip(StatusCode::PARTIAL_CONTENT, &headers, Some(4), 4).is_err());
        assert!(require_full_clip(StatusCode::OK, &headers, Some(3), 4).is_err());
        headers.insert(CONTENT_RANGE, "bytes 0-3/4".parse()?);
        assert!(require_full_clip(StatusCode::OK, &headers, Some(4), 4).is_err());
        Ok(())
    }

    #[test]
    fn verification_requires_matching_bytes_and_both_eofs() -> Result<()> {
        let cancel = Cancel::default();
        let clip = vec![7u8; 128 * 1024 + 1];
        let size = clip.len() as u64;
        compare_clip(&clip[..], &clip[..], size, &cancel)?;
        let mut changed = clip.clone();
        *changed.last_mut().unwrap() = 0;
        assert!(compare_clip(&clip[..], &changed[..], size, &cancel).is_err());
        assert!(compare_clip(&clip[..], &clip[1..], size, &cancel).is_err());
        assert!(compare_clip(&clip[1..], &clip[..], size, &cancel).is_err());
        assert!(compare_clip(&clip[..], &clip[1..], size - 1, &cancel).is_err());
        assert!(compare_clip(&clip[1..], &clip[..], size - 1, &cancel).is_err());
        cancel.store(true, Ordering::Relaxed);
        assert!(compare_clip(&clip[..], &clip[..], size, &cancel).is_err());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn cleanup_pins_only_single_link_files_and_removes_by_handle() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("clip.mp4");
        let alias = dir.path().join("alias.mp4");
        fs::write(&path, b"saved")?;
        let identity = saved_clip_identity(&File::open(&path)?)?;
        fs::hard_link(&path, &alias)?;
        assert!(pin_clip(&path).is_err());
        fs::remove_file(&alias)?;
        let mut file = pin_clip(&path)?;
        assert_eq!(saved_clip_identity(&file)?, identity);
        assert!(File::options().write(true).open(&path).is_err());
        assert!(fs::rename(&path, &alias).is_err());
        compare_clip(&mut file, &b"saved"[..], 5, &Cancel::default())?;
        remove_verified_clip(file)?;
        assert!(!path.try_exists()?);
        Ok(())
    }

    #[test]
    fn accepts_https_and_loopback_origins_only() -> Result<()> {
        for u in [
            "http://tools.example.test",
            "https://user@tools.example.test",
            "https://tools.example.test/path",
            "ftp://127.0.0.1",
            "https://tools.example.test?query",
            "https://tools.example.test#fragment",
        ] {
            assert!(origin(u).is_err(), "{u}")
        }
        assert_eq!(
            origin("https://Media.example.test:443/")?,
            "https://media.example.test"
        );
        assert_eq!(origin("http://[::1]:3133/")?, "http://[::1]:3133");
        Ok(())
    }
    #[test]
    fn cloud_game_uses_only_original_video_filenames() -> Result<()> {
        let api = Api::new("https://app.example.test", "", "test-only", 8)?;
        let title = "Star Race replay 2026-12-26 20-10-00 12abc.mp4";
        let mut row = json!({"id":"abc","name":"stored.mp4","type":"video/mp4","originalName":title});
        assert_eq!(api.format(&row)?["game"], "Star Race");
        row["type"] = json!("image/png");
        assert_eq!(api.format(&row)?["game"], "");
        row["type"] = json!("video/mp4");
        row["name"] = json!(title);
        row["originalName"] = Value::Null;
        assert_eq!(api.format(&row)?["game"], "");
        Ok(())
    }

    #[test]
    fn links_are_built_from_only_the_configured_cdn() -> Result<()> {
        let api = Api::new(
            "https://app.example.test",
            "https://links.example.test",
            "test-only",
            8,
        )?;
        let (normal, raw) = api.links(
            &json!({"name":"my clip.mp4","url":"https://upload.example.test/f/clip?discard=yes"}),
        )?;
        assert_eq!(normal, "https://links.example.test/f/clip");
        assert_eq!(raw, "https://links.example.test/raw/my%20clip.mp4");
        assert!(part("a/b").is_err());
        assert!(part("..").is_err());
        Ok(())
    }
    #[test]
    fn cancellation_interrupts_the_reader() {
        let flag = Cancel::default();
        flag.store(true, Ordering::Relaxed);
        let mut reader = StreamProgress {
            input: &b"sample"[..],
            start: 0,
            bytes: 0,
            total: 6,
            cancel: flag,
            progress: Arc::new(|_| panic!("Canceled reader should not report progress")),
        };
        assert!(reader.read(&mut [0; 16]).is_err());
        assert_eq!(reader.bytes, 0)
    }
}
