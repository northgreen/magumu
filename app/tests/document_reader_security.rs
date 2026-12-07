//! 外置格式沿用来源信任、常规文件、预算、原子重载与撤权合同。
use composition_host::Application;
use magumu::sources::{
    InstructionLoader, InstructionStore, ProjectScope, SourceErrorKind,
    reader::Reader,
    skills::{Settings, SkillCatalog},
};
use magumu_document_formats::{Formats, FormatsInputs};
use sha2::{Digest, Sha256};
use std::{fs, rc::Rc};

#[tokio::test(flavor = "current_thread")]
async fn authorized_bytes_only_and_atomic_reload_keep_old_snapshots() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let global = temp.path().join("global");
            let project = temp.path().join("project");
            fs::create_dir_all(&global).unwrap();
            fs::create_dir_all(project.join(".git")).unwrap();
            fs::create_dir_all(project.join("sub")).unwrap();
            let original = "全局 éλ\r\nbody\r\n";
            let global_path = global.join("AGENTS.rst");
            fs::write(&global_path, original).unwrap();
            fs::write(project.join("AGENTS.rst"), [0xff]).unwrap();
            let app = Application::new();
            app.start().await.unwrap();
            let instance =
                app.install::<Formats>(FormatsInputs {}).await.unwrap();
            let reader = Reader::connect(&app).await.unwrap();
            let untrusted =
                ProjectScope::discover(&project, &project, false).unwrap();
            let safe = InstructionStore::open_async(
                InstructionLoader {
                    global: global.clone(),
                    project: untrusted,
                },
                Some(reader.clone()),
            )
            .await
            .unwrap();
            assert_eq!(safe.snapshot().sections.len(), 1);
            assert_eq!(safe.snapshot().sections[0].text, original);
            assert_eq!(
                safe.snapshot().sections[0].source.digest,
                format!("{:x}", Sha256::digest(original.as_bytes()))
            );
            fs::write(project.join("AGENTS.rst"), "project").unwrap();
            let trusted =
                ProjectScope::discover(&project, &project, true).unwrap();
            let store = InstructionStore::open_async(
                InstructionLoader {
                    global: global.clone(),
                    project: trusted.clone(),
                },
                Some(reader.clone()),
            )
            .await
            .unwrap();
            let old = store.snapshot();
            let nested = store
                .snapshot_for_async(&project, &project.join("sub"))
                .await
                .unwrap();
            fs::write(&global_path, "must remain candidate").unwrap();
            fs::write(project.join("sub/AGENTS.rst"), [0xff]).unwrap();
            assert_eq!(
                store.reload_async().await.unwrap_err().kind,
                SourceErrorKind::InvalidEncoding
            );
            assert!(Rc::ptr_eq(&old, &store.snapshot()));
            assert!(Rc::ptr_eq(
                &nested,
                &store
                    .snapshot_for_async(&project, &project.join("sub"))
                    .await
                    .unwrap()
            ));
            fs::write(&global_path, vec![b'a'; 2 * 1024 * 1024 + 1]).unwrap();
            assert_eq!(
                store.reload_async().await.unwrap_err().kind,
                SourceErrorKind::TooLarge
            );
            assert!(Rc::ptr_eq(&old, &store.snapshot()));
            fs::write(&global_path, original).unwrap();
            fs::remove_file(project.join("sub/AGENTS.rst")).unwrap();
            let gp = global.join("skills/global/SKILL.rst");
            let pp = project.join(".magumu/skills/project/SKILL.rst");
            for (path, name) in [(&gp, "global"), (&pp, "project")] {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(
                    path,
                    format!(":name: {name}\n:description: 描述\n\n正文"),
                )
                .unwrap();
            }
            let skills = SkillCatalog::open_async(
                global.clone(),
                trusted,
                Settings::default(),
                false,
                Some(reader.clone()),
            )
            .await
            .unwrap();
            let old_skills = skills.snapshot();
            assert_eq!(old_skills.skills.len(), 2);
            skills.revoke_project().unwrap();
            assert_eq!(skills.snapshot().skills.len(), 1);
            assert_eq!(skills.snapshot().skills[0].name, "global");
            assert_eq!(
                skills
                    .expand_async("project", old_skills.generation, "")
                    .await
                    .unwrap_err()
                    .kind,
                SourceErrorKind::StaleSkill
            );
            let next = skills.snapshot();
            fs::write(
                &gp,
                ":name: global\n:description: 描述\n:path: /other/file\n\nbody",
            )
            .unwrap();
            assert_eq!(
                skills.reload_async().await.unwrap_err().kind,
                SourceErrorKind::InvalidFrontmatter
            );
            assert!(Rc::ptr_eq(&next, &skills.snapshot()));
            #[cfg(unix)]
            {
                use std::os::unix::{ffi::OsStrExt, fs::symlink};
                let outside = temp.path().join("outside.rst");
                fs::write(&outside, "secret").unwrap();
                fs::remove_file(&global_path).unwrap();
                symlink(&outside, &global_path).unwrap();
                assert_eq!(
                    store.reload_async().await.unwrap_err().kind,
                    SourceErrorKind::OutsideTrustedRoot
                );
                fs::remove_file(&global_path).unwrap();
                let cpath =
                    std::ffi::CString::new(global_path.as_os_str().as_bytes())
                        .unwrap();
                // SAFETY: 创建隔离临时目录内的FIFO，路径有效且无共享资源。
                assert_eq!(unsafe { libc::mkfifo(cpath.as_ptr(), 0o600) }, 0);
                assert_eq!(
                    store.reload_async().await.unwrap_err().kind,
                    SourceErrorKind::NotRegularFile
                );
            }
            reader.retire().await.unwrap();
            instance.retire().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
