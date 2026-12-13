use magumu::sources::*;
use magumu_context::InstructionSnapshotExt;
use proptest::prelude::*;
use std::{fs, path::Path, rc::Rc};
fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}
fn loader(root: &Path, trusted: bool) -> InstructionLoader {
    let project = root.join("project");
    fs::create_dir_all(project.join(".git")).unwrap();
    let active = project.join("src/deep");
    fs::create_dir_all(&active).unwrap();
    InstructionLoader {
        global: root.join("global"),
        project: ProjectScope::discover(&project, &active, trusted).unwrap(),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(25))]

    #[test]
    fn agent_freeze_reads_latest_without_mutating_existing_snapshots(
        body in "[\\p{L}\\p{N}]{1,48}",
    ) {
        let temp = tempfile::tempdir().unwrap();
        let loader = loader(temp.path(), true);
        let paths = [
            loader.global.join("AGENTS.md"),
            loader.project.root.join("AGENTS.md"),
            loader.project.active.join("AGENTS.md"),
            loader.project.root.join(".magumu/APPEND_SYSTEM.md"),
        ];
        for (index, path) in paths.iter().enumerate() {
            write(path, &format!("initial_{index}_{body}"));
        }
        let store = InstructionStore::open(loader.clone()).unwrap();
        let published = store.snapshot();
        let first = store.freeze_for_agent(
            &loader.project.workspace, &loader.project.active,
        ).unwrap();
        let original = first.system_for_role("");
        for (index, path) in paths.iter().enumerate() {
            write(path, &format!("updated_{index}_{body}"));
        }
        let second = store.freeze_for_agent(
            &loader.project.workspace, &loader.project.active,
        ).unwrap();
        prop_assert_eq!(&first.system_for_role(""), &original);
        prop_assert!(Rc::ptr_eq(&published, &store.snapshot()));
        prop_assert_ne!(&first.digest, &second.digest);
        let latest = second.system_for_role("");
        for index in 0..paths.len() {
            let old = format!("initial_{index}_{body}");
            let new = format!("updated_{index}_{body}");
            prop_assert!(original.contains(&old));
            prop_assert!(latest.contains(&new));
            prop_assert!(!latest.contains(&old));
        }
        fs::write(&paths[0], [0xff]).unwrap();
        prop_assert_eq!(
            store.freeze_for_agent(
                &loader.project.workspace, &loader.project.active,
            ).unwrap_err().kind,
            SourceErrorKind::InvalidEncoding,
        );
        prop_assert_eq!(first.system_for_role(""), original);
        prop_assert_eq!(second.system_for_role(""), latest);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn reader_replacement_keeps_frozen_agent_text_without_reading_disk() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use composition_host::Application;
            use magumu::sources::reader::Reader;
            use magumu_document_formats::{Formats, FormatsInputs};

            let temp = tempfile::tempdir().unwrap();
            let loader = loader(temp.path(), true);
            let path = loader.global.join("AGENTS.rst");
            let body = format!("冻结指令_{}", temp.path().display());
            write(&path, &body);
            let app = Application::new();
            app.start().await.unwrap();
            let original =
                app.install::<Formats>(FormatsInputs {}).await.unwrap();
            let reader = Reader::connect(&app).await.unwrap();
            let store = InstructionStore::open_async(
                loader.clone(),
                Some(reader.clone()),
            )
            .await
            .unwrap();
            let frozen = store
                .freeze_for_agent_async(
                    &loader.project.workspace,
                    &loader.project.active,
                )
                .await
                .unwrap();
            let system = frozen.system_for_role("");
            fs::write(&path, [0xff]).unwrap();
            reader.retire().await.unwrap();
            original.retire().await.unwrap();
            let replacement =
                app.install::<Formats>(FormatsInputs {}).await.unwrap();
            let next_reader = Reader::connect(&app).await.unwrap();
            let cached = store
                .snapshot_for_async(
                    &loader.project.workspace,
                    &loader.project.active,
                )
                .await
                .unwrap();
            assert_eq!(cached.digest, frozen.digest);
            assert_eq!(frozen.system_for_role(""), system);
            assert!(system.contains(&body));
            assert_eq!(
                store
                    .freeze_for_agent_async(
                        &loader.project.workspace,
                        &loader.project.active,
                    )
                    .await
                    .unwrap_err()
                    .kind,
                SourceErrorKind::InvalidEncoding,
            );
            next_reader.retire().await.unwrap();
            replacement.retire().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
#[test]
fn only_ancestor_rules_accumulate_and_append_is_project_first() {
    let temp = tempfile::tempdir().unwrap();
    let loader = loader(temp.path(), true);
    write(&loader.global.join("AGENTS.md"), "GLOBAL");
    write(&loader.global.join("APPEND_SYSTEM.md"), "GLOBAL_APPEND");
    write(&loader.project.root.join("AGENTS.md"), "ROOT");
    write(&loader.project.root.join("src/AGENTS.md"), "SRC");
    write(&loader.project.root.join("src/deep/AGENTS.md"), "DEEP");
    write(&loader.project.root.join("other/AGENTS.md"), "NEVER");
    write(&loader.project.root.join("AGENT.md"), "WRONG_NAME");
    write(
        &loader.project.root.join(".magumu/APPEND_SYSTEM.md"),
        "PROJECT_APPEND",
    );
    let snapshot = loader.load(1).unwrap();
    let system = snapshot.system_for_role("ROLE");
    let fragments = ["GLOBAL", "ROOT", "SRC", "DEEP", "ROLE", "PROJECT_APPEND"];
    let positions = fragments.map(|s| system.find(s).unwrap());
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
    for text in ["NEVER", "WRONG_NAME", "GLOBAL_APPEND"] {
        assert!(!system.contains(text));
    }
    fs::remove_file(loader.project.root.join(".magumu/APPEND_SYSTEM.md"))
        .unwrap();
    assert!(
        loader
            .load(2)
            .unwrap()
            .system_for_role("ROLE")
            .contains("GLOBAL_APPEND")
    );
}
#[test]
fn untrusted_project_never_reads_even_invalid_utf8_and_falls_back_to_global_append()
 {
    let temp = tempfile::tempdir().unwrap();
    let loader = loader(temp.path(), false);
    write(&loader.global.join("AGENTS.md"), "GLOBAL");
    write(&loader.global.join("APPEND_SYSTEM.md"), "SAFE_APPEND");
    fs::write(loader.project.root.join("AGENTS.md"), [0xff]).unwrap();
    write(
        &loader.project.root.join(".magumu/APPEND_SYSTEM.md"),
        "SELF_TRUST=true",
    );
    let snapshot = loader.load(1).unwrap();
    assert!(snapshot.sources.iter().any(|s| s.status == "untrusted"));
    assert!(snapshot.system_for_role("ROLE").contains("SAFE_APPEND"));
    assert!(!snapshot.system_for_role("ROLE").contains("SELF_TRUST"));
}
#[test]
fn explicit_reload_publishes_once_and_failure_keeps_old_rc() {
    let temp = tempfile::tempdir().unwrap();
    let loader = loader(temp.path(), true);
    let path = loader.global.join("AGENTS.md");
    write(&path, "OLD");
    let store = InstructionStore::open(loader.clone()).unwrap();
    let in_flight = store.snapshot();
    write(&path, "NEW");
    assert_eq!(store.snapshot().generation, 1);
    let new = store.reload().unwrap();
    assert_eq!(new.generation, 2);
    assert_ne!(in_flight.digest, new.digest);
    assert!(in_flight.system_for_role("ROLE").contains("OLD"));
    assert!(!new.system_for_role("ROLE").contains("OLD"));
    write(&path, "UNPUBLISHED");
    fs::write(loader.project.root.join("AGENTS.md"), [0xff]).unwrap();
    assert_eq!(
        store.reload().unwrap_err().kind,
        SourceErrorKind::InvalidEncoding
    );
    assert!(Rc::ptr_eq(&new, &store.snapshot()));
    assert_eq!(store.snapshot().generation, 2);
}

#[test]
fn explicit_agent_workspace_preparation_does_not_inherit_another_worktree_trust()
 {
    let temp = tempfile::tempdir().unwrap();
    let loader = loader(temp.path(), true);
    write(&loader.global.join("AGENTS.md"), "GLOBAL_SHARED");
    write(&loader.project.root.join("AGENTS.md"), "FIRST_PROJECT_ONLY");
    let store = InstructionStore::open(loader.clone()).unwrap();
    let other = temp.path().join("second-worktree");
    fs::create_dir_all(other.join(".jj")).unwrap();
    write(&other.join("AGENTS.md"), "SECOND_UNAPPROVED");
    let second = store.for_workspace(&other, &other).unwrap();
    let system = second.snapshot().system_for_role("ROLE");
    assert!(system.contains("GLOBAL_SHARED"));
    assert!(!system.contains("FIRST_PROJECT_ONLY"));
    assert!(!system.contains("SECOND_UNAPPROVED"));
    assert!(
        second
            .snapshot()
            .sources
            .iter()
            .any(|s| s.status == "untrusted")
    );
    let same = store
        .for_workspace(&loader.project.root, &loader.project.active)
        .unwrap();
    assert!(
        same.snapshot()
            .system_for_role("ROLE")
            .contains("FIRST_PROJECT_ONLY")
    );
}
#[test]
fn boundaries_work_for_git_linked_worktrees_jj_and_no_vcs() {
    let temp = tempfile::tempdir().unwrap();
    let outer = temp.path().join("repo");
    fs::create_dir_all(outer.join(".git")).unwrap();
    for marker in [".git", ".jj"] {
        let worktree = outer.join(format!("worktree-{marker}"));
        fs::create_dir_all(worktree.join("src")).unwrap();
        write(&worktree.join(marker), "marker");
        let scope = ProjectScope::discover(
            &worktree.join("src"),
            &worktree.join("src"),
            true,
        )
        .unwrap();
        assert_eq!(scope.root, worktree);
    }
    let plain = temp.path().join("plain/sub");
    fs::create_dir_all(&plain).unwrap();
    let scope = ProjectScope::discover(&plain, &plain, true).unwrap();
    assert_eq!(scope.root, plain);
    assert!(ProjectScope::discover(&scope.workspace, &outer, true).is_err());
}
#[test]
fn nested_worktree_is_not_an_implicit_active_directory_change() {
    let temp = tempfile::tempdir().unwrap();
    let loader = loader(temp.path(), true);
    let nested = loader.project.root.join("nested");
    fs::create_dir_all(nested.join(".jj")).unwrap();
    assert!(
        ProjectScope::discover(&loader.project.root, &nested, true).is_err()
    );
}
#[test]
fn bounded_utf8_regular_files_and_symlink_root_checks() {
    let temp = tempfile::tempdir().unwrap();
    let loader = loader(temp.path(), true);
    let path = loader.global.join("AGENTS.md");
    write(&path, "\u{feff}BOM allowed");
    assert_eq!(loader.load(1).unwrap().sections[0].text, "BOM allowed");
    fs::write(&path, [0xff]).unwrap();
    assert_eq!(
        loader.load(1).unwrap_err().kind,
        SourceErrorKind::InvalidEncoding
    );
    write(&path, &"a".repeat(FILE_LIMIT + 1));
    assert_eq!(loader.load(1).unwrap_err().kind, SourceErrorKind::TooLarge);
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert_eq!(
        loader.load(1).unwrap_err().kind,
        SourceErrorKind::NotRegularFile
    );
    fs::remove_dir(&path).unwrap();
    #[cfg(unix)]
    {
        let outside = temp.path().join("outside.md");
        write(&outside, "NOT_TRUSTED");
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        assert_eq!(
            loader.load(1).unwrap_err().kind,
            SourceErrorKind::OutsideTrustedRoot
        );
        fs::remove_file(&path).unwrap();
        let inside = loader.global.join("inside.md");
        write(&inside, "TRUSTED_ALIAS");
        std::os::unix::fs::symlink(&inside, &path).unwrap();
        assert_eq!(loader.load(1).unwrap().sections[0].text, "TRUSTED_ALIAS");
    }
}
#[test]
fn accumulated_budget_is_not_silently_truncated() {
    let temp = tempfile::tempdir().unwrap();
    let loader = loader(temp.path(), true);
    let full = "a".repeat(FILE_LIMIT);
    for path in [
        loader.global.join("AGENTS.md"),
        loader.project.root.join("AGENTS.md"),
        loader.project.root.join("src/AGENTS.md"),
        loader.project.active.join("AGENTS.md"),
        loader.project.root.join(".magumu/APPEND_SYSTEM.md"),
    ] {
        write(&path, &full);
    }
    assert_eq!(loader.load(1).unwrap_err().kind, SourceErrorKind::TooLarge);
}

/// 冻结的全局 APPEND 与磁盘项目链共享同一个 8MiB 预算。
#[test]
fn frozen_append_budget_rejects_first_scope_and_reload_keeps_all_old_snapshots()
{
    let temp = tempfile::tempdir().unwrap();
    let mut loader = loader(temp.path(), true);
    let child = loader.project.active.clone();
    loader.project.active = loader.project.workspace.clone();
    let full = "a".repeat(FILE_LIMIT);
    for path in [
        loader.global.join("AGENTS.md"),
        loader.global.join("APPEND_SYSTEM.md"),
        loader.project.root.join("AGENTS.md"),
        loader.project.root.join("src/AGENTS.md"),
        child.join("AGENTS.md"),
    ] {
        write(&path, &full);
    }
    let store = InstructionStore::open(loader.clone()).unwrap();
    let primary = store.snapshot();
    let first_error = store.snapshot_for(&child, &child).err().map(|e| e.kind);
    assert!(Rc::ptr_eq(&primary, &store.snapshot()));

    // 恰好 8MiB 可以发布；随后只增加 scoped 内容，primary 仍然合法。
    write(&child.join("AGENTS.md"), "");
    // 单独的 store 避免错误发布的候选影响 reload 路径复现。
    let store = InstructionStore::open(loader.clone()).unwrap();
    let primary = store.snapshot();
    let scoped = store.snapshot_for(&child, &child).unwrap();
    assert_eq!(
        scoped.sections.iter().map(|s| s.text.len()).sum::<usize>(),
        8 * 1024 * 1024
    );
    write(&child.join("AGENTS.md"), &full);
    let reload_error = store.reload().err().map(|e| e.kind);
    assert_eq!(
        (first_error, reload_error),
        (
            Some(SourceErrorKind::TooLarge),
            Some(SourceErrorKind::TooLarge)
        ),
        "initial scoped and reload budget"
    );
    assert!(Rc::ptr_eq(&primary, &store.snapshot()));
    assert!(Rc::ptr_eq(
        &scoped,
        &store.snapshot_for(&child, &child).unwrap()
    ));
    assert_eq!(store.snapshot().generation, 1);

    write(&child.join("AGENTS.md"), "");
    assert_eq!(store.reload().unwrap().generation, 2);
    assert_eq!(store.snapshot_for(&child, &child).unwrap().generation, 2);
}

#[test]
fn reload_validates_every_cached_agent_scope_before_publishing_any() {
    let temp = tempfile::tempdir().unwrap();
    let mut loader = loader(temp.path(), true);
    let child = loader.project.active.clone();
    loader.project.active = loader.project.workspace.clone();
    write(&loader.global.join("AGENTS.md"), "GLOBAL_OLD");
    write(&child.join("AGENTS.md"), "CHILD_OLD");
    let store = InstructionStore::open(loader.clone()).unwrap();
    let primary = store.snapshot();
    let scoped = store.snapshot_for(&child, &child).unwrap();
    write(&loader.global.join("AGENTS.md"), "GLOBAL_NEW");
    fs::write(child.join("AGENTS.md"), [0xff]).unwrap();
    assert_eq!(
        store.reload().unwrap_err().kind,
        SourceErrorKind::InvalidEncoding
    );
    assert!(Rc::ptr_eq(&primary, &store.snapshot()));
    let unchanged = store.snapshot_for(&child, &child).unwrap();
    assert!(Rc::ptr_eq(&scoped, &unchanged));
    write(&child.join("AGENTS.md"), "CHILD_NEW");
    assert_eq!(store.reload().unwrap().generation, 2);
    let new = store.snapshot_for(&child, &child).unwrap();
    assert_eq!(new.generation, 2);
    assert!(new.system_for_role("ROLE").contains("GLOBAL_NEW"));
    assert!(new.system_for_role("ROLE").contains("CHILD_NEW"));
}

#[cfg(unix)]
#[test]
fn canonical_aliases_are_deduplicated_and_non_utf8_paths_are_rejected() {
    use std::os::unix::{ffi::OsStringExt, fs::symlink};
    let temp = tempfile::tempdir().unwrap();
    let mut loader = loader(temp.path(), true);
    loader.global = loader.project.root.clone();
    write(&loader.global.join("AGENTS.md"), "ONLY_ONCE");
    symlink(
        loader.global.join("AGENTS.md"),
        loader.project.active.join("AGENTS.md"),
    )
    .unwrap();
    let snapshot = loader.load(1).unwrap();
    assert_eq!(
        snapshot
            .system_for_role("ROLE")
            .matches("ONLY_ONCE")
            .count(),
        1
    );
    assert!(snapshot.sources.iter().any(|s| s.status == "shadowed"));
    loader.global = temp
        .path()
        .join(std::ffi::OsString::from_vec(vec![b'g', 0xff]));
    fs::create_dir(&loader.global).unwrap();
    assert_eq!(
        loader.load(1).unwrap_err().kind,
        SourceErrorKind::InvalidEncoding
    );
}

#[test]
fn workspace_diagnosis_keeps_the_failed_path_and_operation() {
    use magumu_session_api::{
        Error, WorkspaceFailure as Reason, WorkspaceOperation as Op,
    };

    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let workspace = root.join("workspace");
    let missing = root.join("missing");
    let file = root.join("file");
    let nested = workspace.join("nested");
    let child = nested.join("child");
    fs::create_dir_all(&child).unwrap();
    fs::write(nested.join(".git"), "gitdir: example").unwrap();
    fs::write(&file, "fixture").unwrap();
    let file_child = file.join("child");
    let cases = [
        (
            &missing,
            &missing,
            &missing,
            Op::OpenWorkspace,
            Reason::Missing,
            "路径不存在",
        ),
        (
            &file,
            &file,
            &file,
            Op::OpenWorkspace,
            Reason::NotDirectory,
            "不是目录",
        ),
        (
            &file_child,
            &file_child,
            &file_child,
            Op::OpenWorkspace,
            Reason::NotDirectory,
            "不是目录",
        ),
        (
            &workspace,
            &missing,
            &missing,
            Op::OpenActiveDirectory,
            Reason::Missing,
            "路径不存在",
        ),
        (
            &workspace,
            &root,
            &root,
            Op::OpenActiveDirectory,
            Reason::OutsideWorkspace,
            "越过工作区边界",
        ),
        (
            &workspace,
            &child,
            &nested,
            Op::FindRepositoryBoundary,
            Reason::NestedRepository,
            "嵌套仓库",
        ),
    ];
    for (workspace, active, path, operation, reason, label) in cases {
        let source =
            ProjectScope::discover(workspace, active, true).unwrap_err();
        let message = source.to_string();
        assert!(message.contains(label));
        assert!(message.contains("请"));
        assert_eq!(source.path, *path);
        let error = Error::from(source);
        assert_eq!(error.to_string(), message);
        let Error::WorkspaceUnavailable(diagnostic) = error else {
            panic!("预期类型化工作区错误，收到 {error:?}");
        };
        assert_eq!(diagnostic.operation, operation);
        assert_eq!(diagnostic.reason, reason);
        assert_eq!(diagnostic.path, path.display().to_string());
    }
}

#[cfg(unix)]
#[test]
fn workspace_diagnosis_reports_system_permission_and_other_io() {
    use magumu_session_api::{Error, WorkspaceFailure};
    use std::os::unix::fs::{PermissionsExt, symlink};

    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("not-searchable");
    fs::create_dir(&directory).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o400)).unwrap();
    let probe = directory.join(".git").try_exists();
    let result = ProjectScope::discover(&directory, &directory, false);
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    if probe.is_err_and(|error| {
        error.kind() == std::io::ErrorKind::PermissionDenied
    }) {
        assert!(matches!(Error::from(result.unwrap_err()),
            Error::WorkspaceUnavailable(diagnostic)
                if diagnostic.reason == WorkspaceFailure::PermissionDenied));
    }

    let link = temp.path().join("self-link");
    symlink(&link, &link).unwrap();
    let error = ProjectScope::discover(&link, &link, false).unwrap_err();
    assert!(
        matches!(Error::from(error), Error::WorkspaceUnavailable(diagnostic)
        if diagnostic.reason == WorkspaceFailure::Io)
    );
}

#[cfg(unix)]
#[test]
fn unreadable_project_instructions_keep_agent_scope() {
    use magumu_session_api::{Error, WorkspaceFailure, WorkspaceOperation};
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let loader = loader(temp.path(), true);
    let local = loader.project.active.join("AGENTS.md");
    let global = loader.global.join("AGENTS.md");
    write(&local, "project instruction");
    write(&global, "global instruction");
    fs::set_permissions(&local, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(&local).is_ok() {
        return;
    }
    assert!(matches!(Error::from(loader.load(1).unwrap_err()),
        Error::WorkspaceUnavailable(diagnostic)
            if diagnostic.path == local.display().to_string()
            && diagnostic.operation == WorkspaceOperation::ReadProjectInstructions
            && diagnostic.reason == WorkspaceFailure::PermissionDenied));

    fs::set_permissions(&local, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&global, fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(
        loader.load(1).unwrap_err().kind,
        SourceErrorKind::PermissionDenied,
    );
}
