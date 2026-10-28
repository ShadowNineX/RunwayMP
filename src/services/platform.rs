use super::http::IdleCap;
use std::collections::{HashSet, VecDeque};
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{Connector, DefaultConnector};
use url::Url;

const MAX_REQUESTS: usize = 16;
const MAX_RESPONSES: usize = 32;
const MAX_BODY: usize = 64 * 1024;
const MAX_RESPONSE: usize = 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Response {
    pub generation: u64,
    pub tag: String,
    pub status: u16,
    pub body: String,
    pub error: String,
}

#[derive(Clone)]
struct Request {
    generation: u64,
    base_url: String,
    token: String,
    tag: String,
    method: String,
    path: String,
    body: String,
}

#[derive(Default)]
struct State {
    base_url: String,
    token: String,
    requests: VecDeque<Request>,
    pending_tags: HashSet<String>,
    responses: Vec<Response>,
    stopping: bool,
}

/// A bounded, generation-cancelled HTTP worker.  Tokens only ever travel in
/// request headers; this type never formats them into errors or logs.
pub struct PlatformClient {
    state: Arc<(Mutex<State>, Condvar)>,
    active: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    worker: Option<JoinHandle<()>>,
}

impl Default for PlatformClient {
    fn default() -> Self {
        Self::new()
    }
}

impl PlatformClient {
    pub fn new() -> Self {
        let state = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let active = Arc::new(AtomicBool::new(false));
        let generation = Arc::new(AtomicU64::new(0));
        let worker_state = Arc::clone(&state);
        let worker_active = Arc::clone(&active);
        let worker_generation = Arc::clone(&generation);
        let worker =
            thread::spawn(move || worker_loop(worker_state, worker_active, worker_generation));
        Self {
            state,
            active,
            generation,
            worker: Some(worker),
        }
    }

    pub fn valid_base_url(value: &str, allow_loopback_http: bool) -> bool {
        if value.is_empty() || value.len() > 2048 || value.contains(['\r', '\n', '\t']) {
            return false;
        }
        let Ok(url) = Url::parse(value) else {
            return false;
        };
        if url.username() != ""
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.host_str().is_none()
        {
            return false;
        }
        if url.scheme() == "https" {
            return true;
        }
        allow_loopback_http
            && url.scheme() == "http"
            && matches!(
                url.host_str(),
                Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
            )
    }

    pub fn open(&self, mut base_url: String, allow_loopback_http: bool) -> Result<(), String> {
        self.close();
        if !Self::valid_base_url(&base_url, allow_loopback_http) {
            return Err(
                "The multiplayer service address is missing or invalid. HTTPS is required.".into(),
            );
        }
        while base_url.ends_with('/') {
            base_url.pop();
        }
        let (lock, _) = &*self.state;
        lock.lock().expect("platform state poisoned").base_url = base_url;
        self.active.store(true, Ordering::Release);
        Ok(())
    }

    pub fn close(&self) {
        self.active.store(false, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        let (lock, wake) = &*self.state;
        let mut state = lock.lock().expect("platform state poisoned");
        state.requests.clear();
        state.pending_tags.clear();
        state.responses.clear();
        state.token.clear();
        state.base_url.clear();
        wake.notify_all();
    }

    pub fn cancel_pending(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        let (lock, wake) = &*self.state;
        let mut state = lock.lock().expect("platform state poisoned");
        state.requests.clear();
        state.pending_tags.clear();
        state.responses.clear();
        wake.notify_all();
    }

    pub fn set_token(&self, token: String) {
        let (lock, _) = &*self.state;
        let mut state = lock.lock().expect("platform state poisoned");
        state.token.clear();
        if token.len() <= 4096 && token.bytes().all(|byte| byte > 32 && byte < 127) {
            state.token = token;
        }
    }

    pub fn request(&self, tag: String, method: String, path: String, body: String) -> bool {
        if !self.active()
            || !path.starts_with('/')
            || path.contains(['\r', '\n'])
            || body.len() > MAX_BODY
        {
            return false;
        }
        let (lock, wake) = &*self.state;
        let mut state = lock.lock().expect("platform state poisoned");
        if !self.active()
            || state.requests.len() >= MAX_REQUESTS
            || state.pending_tags.contains(&tag)
        {
            return false;
        }
        let base_url = state.base_url.clone();
        let token = state.token.clone();
        state.pending_tags.insert(tag.clone());
        state.requests.push_back(Request {
            generation: self.generation(),
            base_url,
            token,
            tag,
            method,
            path,
            body,
        });
        wake.notify_one();
        true
    }

    pub fn take_responses(&self) -> Vec<Response> {
        let (lock, _) = &*self.state;
        std::mem::take(&mut lock.lock().expect("platform state poisoned").responses)
    }
    pub fn active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }
    pub fn is_pending(&self, tag: &str) -> bool {
        let (lock, _) = &*self.state;
        lock.lock()
            .expect("platform state poisoned")
            .pending_tags
            .contains(tag)
    }
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
}

impl Drop for PlatformClient {
    fn drop(&mut self) {
        self.close();
        let (lock, wake) = &*self.state;
        lock.lock().expect("platform state poisoned").stopping = true;
        wake.notify_all();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn worker_loop(
    state: Arc<(Mutex<State>, Condvar)>,
    active: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
) {
    loop {
        let request = {
            let (lock, wake) = &*state;
            let mut value = lock.lock().expect("platform state poisoned");
            while value.requests.is_empty() && !value.stopping {
                value = wake.wait(value).expect("platform state poisoned");
            }
            if value.stopping {
                return;
            }
            value.requests.pop_front().expect("request queued")
        };
        if !active.load(Ordering::Acquire)
            || request.generation != generation.load(Ordering::Acquire)
        {
            continue;
        }
        let response = perform(&request, &active, &generation);
        let (lock, _) = &*state;
        let mut value = lock.lock().expect("platform state poisoned");
        let current_generation = generation.load(Ordering::Acquire);
        if request.generation == current_generation {
            value.pending_tags.remove(&request.tag);
        }
        if active.load(Ordering::Acquire)
            && response.generation == current_generation
            && value.responses.len() < MAX_RESPONSES
        {
            value.responses.push(response);
        }
    }
}

fn perform(request: &Request, active: &AtomicBool, generation: &AtomicU64) -> Response {
    let mut result = Response {
        generation: request.generation,
        tag: request.tag.clone(),
        ..Response::default()
    };
    let Ok(url) = Url::parse(&(request.base_url.clone() + &request.path)) else {
        result.error = "Invalid service URL.".into();
        return result;
    };
    let config = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(3)))
        // 4xx/5xx are meaningful platform responses (not transport errors):
        // the caller needs their status/body to clear expired credentials.
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(if request.tag == "auth" {
            15
        } else {
            // Native WinHTTP uses a 3s connect phase and permits up to 10s
            // for the bounded response body.
            10
        })))
        .max_redirects(0)
        .build();
    let agent = ureq::Agent::with_parts(
        config,
        DefaultConnector::default().chain(IdleCap {
            cap: Duration::from_secs(3),
        }),
        DefaultResolver::default(),
    );
    let mut builder = ureq::http::Request::builder()
        .method(request.method.as_str())
        .uri(url.as_str())
        .header("Content-Type", "application/json")
        .header("Accept", "application/json");
    if !request.token.is_empty() {
        builder = builder.header("Authorization", format!("Bearer {}", request.token));
    }
    let response = match builder
        .body(request.body.as_bytes())
        .ok()
        .and_then(|value| agent.run(value).ok())
    {
        Some(value) => value,
        None => {
            result.error = "The multiplayer service could not be reached. Try again.".into();
            return result;
        }
    };
    result.status = response.status().as_u16();
    let mut reader = response.into_body().into_reader();
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        if !active.load(Ordering::Acquire)
            || generation.load(Ordering::Acquire) != request.generation
        {
            result.error = "The service request was cancelled or timed out.".into();
            return result;
        }
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) if bytes.len() + count <= MAX_RESPONSE => {
                bytes.extend_from_slice(&chunk[..count])
            }
            Ok(_) => {
                result.error = "The service response exceeded its size limit.".into();
                return result;
            }
            Err(_) => {
                result.error = "The service response was interrupted.".into();
                return result;
            }
        }
    }
    result.body = String::from_utf8_lossy(&bytes).into_owned();
    result
}

#[cfg(test)]
#[path = "../../tests/unit/services/platform.rs"]
mod tests;
