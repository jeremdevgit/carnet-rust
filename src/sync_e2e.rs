//! End-to-end synchronisation tests against a real WebDAV server (dav-server, in memory)
//! started by the tests themselves, so they also run in CI. A fault injector between the
//! client and the server simulates dropped connections and lost responses.
use crate::{
    Error, id,
    store::Store,
    sync::{self, Config, Outcome, Resolution, Target, resolve, run},
};
use dav_server::{DavHandler, fakels::FakeLs, memfs::MemFs};
use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicI64, Ordering},
};

/// Failure injection: after `budget` more write requests (PUT/DELETE), every following write
/// fails. `apply_before_failing` models a lost response (server applied the write).
pub(crate) struct Faults {
    budget: AtomicI64,
    apply_before_failing: AtomicBool,
    down: AtomicBool,
}
pub(crate) struct TestDav {
    pub url: String,
    pub faults: Arc<Faults>,
    handler: DavHandler,
}
impl TestDav {
    pub fn start() -> Self {
        let handler = DavHandler::builder()
            .filesystem(MemFs::new())
            .locksystem(FakeLs::new())
            .build_handler();
        let faults = Arc::new(Faults {
            budget: AtomicI64::new(i64::MAX),
            apply_before_failing: AtomicBool::new(false),
            down: AtomicBool::new(false),
        });
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std_listener.set_nonblocking(true).unwrap();
        let port = std_listener.local_addr().unwrap().port();
        let (h, f) = (handler.clone(), faults.clone());
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        continue;
                    };
                    let (h, f) = (h.clone(), f.clone());
                    tokio::spawn(async move {
                        let svc = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                            let (h, f) = (h.clone(), f.clone());
                            async move {
                                if f.down.load(Ordering::SeqCst) {
                                    return Err("server down");
                                }
                                let write = matches!(req.method().as_str(), "PUT" | "DELETE");
                                if write && f.budget.fetch_sub(1, Ordering::SeqCst) <= 0 {
                                    if f.apply_before_failing.load(Ordering::SeqCst) {
                                        let _ = h.handle(req).await;
                                    }
                                    return Err("connection dropped");
                                }
                                Ok::<_, &'static str>(h.handle(req).await)
                            }
                        });
                        let _ = http1::Builder::new()
                            .serve_connection(TokioIo::new(stream), svc)
                            .await;
                    });
                }
            });
        });
        let dav = Self {
            url: format!("http://127.0.0.1:{port}/Joplin/"),
            faults,
            handler,
        };
        dav.mkcol();
        dav
    }
    fn mkcol(&self) {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::blocking::Client::new();
        let r = client
            .request(reqwest::Method::from_bytes(b"MKCOL").unwrap(), &self.url)
            .send()
            .unwrap();
        assert!(r.status().is_success(), "MKCOL {}", r.status());
    }
    /// All following writes fail after `n` more writes.
    pub fn fail_writes_after(&self, n: i64, lost_response: bool) {
        self.faults
            .apply_before_failing
            .store(lost_response, Ordering::SeqCst);
        self.faults.budget.store(n, Ordering::SeqCst);
    }
    pub fn heal(&self) {
        self.faults.budget.store(i64::MAX, Ordering::SeqCst);
        self.faults.down.store(false, Ordering::SeqCst);
    }
    pub fn set_down(&self, down: bool) {
        self.faults.down.store(down, Ordering::SeqCst);
    }
    pub fn config(&self) -> Config {
        Config {
            target: Target::WebDav,
            automatic: false,
            server: self.url.clone(),
            email: "tester".into(),
            password: "secret".into(),
            client_id: id(),
            e2ee_password: String::new(),
        }
    }
    #[allow(dead_code)]
    pub fn handler(&self) -> &DavHandler {
        &self.handler
    }
}
fn cancel() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}
struct Client {
    store: Store,
    config: Config,
    _dir: tempfile::TempDir,
}
impl Client {
    fn new(dav: &TestDav) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("p"), &id()).unwrap();
        Self {
            store,
            config: dav.config(),
            _dir: dir,
        }
    }
    fn sync(&mut self) -> Result<Outcome, Error> {
        run(&mut self.store, &self.config, cancel())
    }
    fn sync_ok(&mut self) -> (usize, usize, usize) {
        match self.sync().unwrap() {
            Outcome::Complete {
                uploaded,
                downloaded,
                deleted,
            } => (uploaded, downloaded, deleted),
            Outcome::Conflicts(n) => panic!("unexpected {n} conflicts"),
        }
    }
}

#[test]
fn full_scenario_against_local_webdav_server() {
    let dav = TestDav::start();
    sync::tests::roundtrip_scenario(
        dav.url.clone(),
        Target::WebDav,
        "tester".into(),
        "secret".into(),
    );
}

fn new_note(c: &mut Client, book: &str, title: &str, body: &str) -> crate::store::Note {
    let mut n = c.store.create_note(book, title, false).unwrap();
    n.body = body.into();
    c.store.save(&mut n, "").unwrap();
    n
}

#[test]
fn create_modify_delete_propagate_between_two_clients() {
    let dav = TestDav::start();
    let (mut a, mut b) = (Client::new(&dav), Client::new(&dav));
    let book = a.store.create_notebook("Travail", None).unwrap();
    let n = new_note(&mut a, &book, "Première", "corps v1");
    let (up, _, _) = a.sync_ok();
    assert!(up >= 2);
    b.sync_ok();
    assert_eq!(b.store.note(&n.id).unwrap().body, "corps v1");
    // modification
    let mut n2 = a.store.note(&n.id).unwrap();
    n2.body = "corps v2".into();
    a.store.save(&mut n2, "").unwrap();
    a.sync_ok();
    b.sync_ok();
    assert_eq!(b.store.note(&n.id).unwrap().body, "corps v2");
    // an unchanged second run transfers nothing
    assert_eq!(b.sync_ok(), (0, 0, 0));
    // deletion (trash, then purge)
    let mut n3 = b.store.note(&n.id).unwrap();
    n3.deleted = true;
    b.store.save(&mut n3, "").unwrap();
    b.sync_ok();
    a.sync_ok();
    assert!(a.store.note(&n.id).unwrap().deleted);
    b.store.purge_trash().unwrap();
    b.sync_ok();
    a.sync_ok();
    assert!(a.store.note(&n.id).is_err());
}

#[test]
fn concurrent_edits_conflict_and_both_resolutions_converge() {
    let dav = TestDav::start();
    let (mut a, mut b) = (Client::new(&dav), Client::new(&dav));
    let book = a.store.create_notebook("Conflits", None).unwrap();
    let n1 = new_note(&mut a, &book, "Un", "base 1");
    let n2 = new_note(&mut a, &book, "Deux", "base 2");
    a.sync_ok();
    b.sync_ok();
    a.sync_ok();
    b.sync_ok();
    for (c, text) in [(&mut a, "A"), (&mut b, "B")] {
        for id in [&n1.id, &n2.id] {
            let mut n = c.store.note(id).unwrap();
            n.body = format!("version {text}");
            c.store.save(&mut n, "").unwrap();
        }
    }
    b.sync_ok();
    let Outcome::Conflicts(count) = a.sync().unwrap() else {
        panic!("expected conflicts");
    };
    assert_eq!(count, 2);
    // nothing is overwritten while conflicts are pending
    assert_eq!(a.store.note(&n1.id).unwrap().body, "version A");
    resolve(&mut a.store, &format!("{}.md", n1.id), Resolution::Local).unwrap();
    resolve(&mut a.store, &format!("{}.md", n2.id), Resolution::Remote).unwrap();
    a.sync_ok();
    b.sync_ok();
    assert_eq!(a.store.note(&n1.id).unwrap().body, "version A");
    assert_eq!(b.store.note(&n1.id).unwrap().body, "version A");
    assert_eq!(a.store.note(&n2.id).unwrap().body, "version B");
    assert_eq!(b.store.note(&n2.id).unwrap().body, "version B");
}

#[test]
fn delete_versus_edit_is_a_conflict_not_data_loss() {
    let dav = TestDav::start();
    let (mut a, mut b) = (Client::new(&dav), Client::new(&dav));
    let book = a.store.create_notebook("Suppression", None).unwrap();
    let n = new_note(&mut a, &book, "À garder", "important");
    a.sync_ok();
    b.sync_ok();
    a.sync_ok();
    let mut gone = b.store.note(&n.id).unwrap();
    gone.deleted = true;
    b.store.save(&mut gone, "").unwrap();
    b.store.purge_trash().unwrap();
    b.sync_ok();
    let mut edit = a.store.note(&n.id).unwrap();
    edit.body = "important, modifié".into();
    a.store.save(&mut edit, "").unwrap();
    // whatever the outcome, the edited text must still exist locally
    let _ = a.sync();
    assert_eq!(a.store.note(&n.id).unwrap().body, "important, modifié");
}

#[test]
fn unicode_titles_bodies_tags_and_attachments_roundtrip() {
    let dav = TestDav::start();
    let (mut a, mut b) = (Client::new(&dav), Client::new(&dav));
    let book = a
        .store
        .create_notebook("Carnet 日本語 – العربية 📓", None)
        .unwrap();
    let titles = [
        "Café crème à l’été",
        "日本語のノート",
        "中文笔记：测试",
        "Ελληνικά ñandú Ünïcödé",
        "emoji 🦀🎉 e\u{301} (combining)",
        "עברית שמאל-לימין",
    ];
    let mut ids = Vec::new();
    for (i, t) in titles.iter().enumerate() {
        let mut n = a.store.create_note(&book, t, false).unwrap();
        n.body = format!("# {t}\n\nLigne {i} — « guillemets » & <b>html</b> \\ ; : 漢字\n");
        a.store.save(&mut n, "étiquette-é, 标签").unwrap();
        ids.push((n.id.clone(), n.title.clone(), n.body.clone()));
    }
    let res = a
        .store
        .add_attachment("fichier été 日本.txt", "contenu é漢".as_bytes())
        .unwrap();
    let mut with_att = a
        .store
        .create_note(&book, "Avec pièce jointe", false)
        .unwrap();
    with_att.body = format!("[pj](:/{res})");
    a.store.save(&mut with_att, "").unwrap();
    a.sync_ok();
    b.sync_ok();
    for (id, title, body) in &ids {
        let n = b.store.note(id).unwrap();
        assert_eq!(&n.title, title);
        assert_eq!(&n.body, body);
        assert_eq!(b.store.tags(id).unwrap(), a.store.tags(id).unwrap());
    }
    let att = &b.store.attachments(&with_att.body).unwrap()[0];
    assert_eq!(att.data, "contenu é漢".as_bytes());
    assert_eq!(att.title, "fichier été 日本.txt");
    assert!(
        b.store
            .notebooks()
            .unwrap()
            .iter()
            .any(|n| n.title == "Carnet 日本語 – العربية 📓")
    );
}

#[test]
fn large_attachment_and_large_note_roundtrip() {
    let dav = TestDav::start();
    let (mut a, mut b) = (Client::new(&dav), Client::new(&dav));
    let book = a.store.create_notebook("Gros", None).unwrap();
    // just under the 32 MiB attachment limit, incompressible-looking pattern
    let big: Vec<u8> = (0..(31 * 1024 * 1024u32))
        .map(|i| (i.wrapping_mul(2654435761) >> 24) as u8)
        .collect();
    let res = a.store.add_attachment("gros.bin", &big).unwrap();
    let mut n = a.store.create_note(&book, "Gros fichier", false).unwrap();
    n.body = format!(
        "[gros](:/{res})\n\n{}",
        "é漢 ligne de texte\n".repeat(150_000)
    );
    a.store.save(&mut n, "").unwrap();
    a.sync_ok();
    b.sync_ok();
    let got = &b.store.attachments(&n.body).unwrap()[0];
    assert_eq!(got.data.len(), big.len());
    assert!(got.data == big);
    assert_eq!(b.store.note(&n.id).unwrap().body, n.body);
}

#[test]
fn interrupted_upload_resumes_without_loss_or_duplicates() {
    for lost_response in [false, true] {
        let dav = TestDav::start();
        let (mut a, mut b) = (Client::new(&dav), Client::new(&dav));
        let book = a.store.create_notebook("Coupure", None).unwrap();
        let mut ids = Vec::new();
        for i in 0..8 {
            ids.push(new_note(
                &mut a,
                &book,
                &format!("Note {i}"),
                &format!("texte {i}"),
            ));
        }
        // connection drops after a few writes (the lock file itself is a write)
        dav.fail_writes_after(4, lost_response);
        assert!(a.sync().is_err());
        dav.heal();
        // retry completes; a third client sees every note exactly once
        a.sync_ok();
        b.sync_ok();
        for n in &ids {
            assert_eq!(b.store.note(&n.id).unwrap().body, n.body);
        }
        assert_eq!(b.store.all_notes().unwrap().len(), ids.len());
        assert_eq!(a.sync_ok(), (0, 0, 0));
        // interruption while the *other* side downloads/edits
        let mut e = b.store.note(&ids[0].id).unwrap();
        e.body = "modifié après coupure".into();
        b.store.save(&mut e, "").unwrap();
        dav.fail_writes_after(1, lost_response);
        assert!(b.sync().is_err());
        dav.heal();
        b.sync_ok();
        a.sync_ok();
        assert_eq!(
            a.store.note(&ids[0].id).unwrap().body,
            "modifié après coupure"
        );
    }
}

#[test]
fn offline_server_fails_cleanly_and_keeps_local_data() {
    let dav = TestDav::start();
    let mut a = Client::new(&dav);
    let book = a.store.create_notebook("Hors ligne", None).unwrap();
    let n = new_note(&mut a, &book, "Local", "pas encore synchronisé");
    a.sync_ok();
    let mut e = a.store.note(&n.id).unwrap();
    e.body = "modifié hors ligne".into();
    a.store.save(&mut e, "").unwrap();
    dav.set_down(true);
    assert!(a.sync().is_err());
    assert_eq!(a.store.note(&n.id).unwrap().body, "modifié hors ligne");
    // unreachable host (nothing listening)
    let mut dead = a.config.clone();
    dead.server = "http://127.0.0.1:9/Joplin/".into();
    assert!(run(&mut a.store, &dead, cancel()).is_err());
    dav.set_down(false);
    a.sync_ok();
    let mut b = Client::new(&dav);
    b.sync_ok();
    assert_eq!(b.store.note(&n.id).unwrap().body, "modifié hors ligne");
}

#[test]
fn cancellation_stops_before_writing() {
    let dav = TestDav::start();
    let mut a = Client::new(&dav);
    let book = a.store.create_notebook("Annulation", None).unwrap();
    new_note(&mut a, &book, "N", "x");
    let stop = Arc::new(AtomicBool::new(true));
    assert!(run(&mut a.store, &a.config, stop).is_err());
    a.sync_ok();
}

#[test]
fn corrupted_or_hostile_remote_items_are_rejected_without_touching_local_data() {
    let dav = TestDav::start();
    let (mut a, mut b) = (Client::new(&dav), Client::new(&dav));
    let book = a.store.create_notebook("Sain", None).unwrap();
    let n = new_note(&mut a, &book, "Intact", "données locales");
    a.sync_ok();
    b.sync_ok();
    let http = reqwest::blocking::Client::new();
    let bad_id = id();
    for payload in [
        &b"garbage without properties"[..],
        b"Title\n\nbody\n\nid: not-an-id\ntype_: 1",
        &[0xff, 0xfe, 0x00, 0x01][..],
    ] {
        let r = http
            .put(format!("{}{bad_id}.md", dav.url))
            .basic_auth("tester", Some("secret"))
            .body(payload.to_vec())
            .send()
            .unwrap();
        assert!(r.status().is_success());
        assert!(b.sync().is_err(), "corrupted item must stop the sync");
        assert_eq!(b.store.note(&n.id).unwrap().body, "données locales");
        let _ = http
            .delete(format!("{}{bad_id}.md", dav.url))
            .basic_auth("tester", Some("secret"))
            .send()
            .unwrap();
    }
    b.sync_ok();
}
