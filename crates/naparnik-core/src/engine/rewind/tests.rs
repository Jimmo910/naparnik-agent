use super::*;

#[test]
fn an_interrupt_stops_a_pending_copy_before_any_mark() {
    use crate::config::{PermissionMode, PermissionRules};
    use crate::engine::{Engine, EngineConfig, Op, PermissionPolicy, ToolRegistry};
    use crate::session::JournalWriter;
    use futures_util::FutureExt as _;
    use naparnik_api::{ApiKey, ClientBuilder};

    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let path = root.join("file");
        std::fs::write(&path, "original").unwrap();
        let mut config = EngineConfig::new(root.clone(), root.clone());
        config.backups = Some(Arc::new(Backups::beside(&root.join("journal"))));
        config.journal = Some(Box::new(JournalWriter::from_writer(Vec::new())));
        let policy = PermissionPolicy::new(
            PermissionMode::FullAuto,
            &PermissionRules::default(),
            &root,
            Vec::new(),
        )
        .unwrap();
        // This test takes the state before the engine starts its message loop.
        let client = ClientBuilder::new(ApiKey::parse("test-only").unwrap())
            .base_url("https://example.invalid")
            .build()
            .unwrap();
        let backend = Arc::new(client);
        let mut captured = None;
        let engine = Engine::spawn_with(backend, ToolRegistry::new(), policy, config, |state| {
            captured = Some(state);
            tokio::spawn(async {})
        });
        let mut state = captured.unwrap();
        let paths = [path];
        // Occupy the only blocking worker until the engine has handled the interrupt.
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let worker = tokio::task::spawn_blocking(move || wait.recv());
        {
            let mut copy = std::pin::pin!(state.keep_before(&paths));
            assert!(copy.as_mut().now_or_never().is_none());
            engine.ops.send(Op::Interrupt).unwrap();
            assert!(matches!(
                copy.as_mut().now_or_never(),
                Some(Err(Stop::Interrupted))
            ));
        }
        assert!(state.kept.is_empty());
        release.send(()).unwrap();
        worker.await.unwrap().unwrap();
        engine.task.await.unwrap();
        let before = state.keep_before(&paths).await.unwrap();
        assert!(matches!(before[&paths[0]], FileState::File { .. }));
    });
}

#[tokio::test(start_paused = true)]
async fn only_an_interrupted_call_has_a_deadline_for_the_last_read() {
    let slow = || async {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        BTreeMap::from([(PathBuf::from("file"), FileState::Absent)])
    };
    let start = tokio::time::Instant::now();
    assert!(after_states(true, slow()).await.is_empty());
    assert!(start.elapsed() <= std::time::Duration::from_millis(2100));
    assert_eq!(after_states(false, slow()).await.len(), 1);
}
