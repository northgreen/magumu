//! 平台进程由提醒状态持有，子进程限时并在状态释放时终止。
use super::{DesktopStatus, Target};
use crate::configuration::DesktopNotificationPolicy;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::{io::AsyncBufReadExt, process::Command};

type Ids = Arc<Mutex<BTreeMap<Target, u32>>>;
struct DispatchPolicy {
    mode: DesktopNotificationPolicy,
    focused: bool,
}
impl Default for DispatchPolicy {
    fn default() -> Self {
        Self {
            mode: DesktopNotificationPolicy::Always,
            focused: true,
        }
    }
}
impl DispatchPolicy {
    fn allows(&self) -> bool {
        self.mode.allows(self.focused)
    }
}
struct Delivery {
    target: Option<Target>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Delivery {
    fn drop(&mut self) {
        self.task.abort();
    }
}
pub(super) struct Platform {
    #[cfg(test)]
    pub(super) submitted: usize,
    deliveries: Vec<Delivery>,
    ids: Ids,
    policy: Arc<Mutex<DispatchPolicy>>,
    status: Arc<Mutex<DesktopStatus>>,
    sender: tokio::sync::mpsc::Sender<Target>,
    receiver: tokio::sync::mpsc::Receiver<Target>,
}
impl Default for Platform {
    fn default() -> Self {
        let (sender, receiver) = tokio::sync::mpsc::channel(32);
        Self {
            #[cfg(test)]
            submitted: 0,
            deliveries: vec![],
            ids: Default::default(),
            policy: Default::default(),
            status: Arc::new(Mutex::new(DesktopStatus::Idle)),
            sender,
            receiver,
        }
    }
}
impl Platform {
    pub(super) fn configure(&mut self, mode: DesktopNotificationPolicy) {
        self.policy.lock().unwrap().mode = mode;
    }
    pub(super) fn set_focused(&mut self, focused: bool) {
        self.policy.lock().unwrap().focused = focused;
    }
    pub(super) fn status(&self) -> DesktopStatus {
        self.status.lock().unwrap().clone()
    }
    pub(super) fn activation(&mut self) -> Option<Target> {
        self.receiver.try_recv().ok()
    }
    pub(super) fn close(&mut self, target: Target) {
        self.deliveries.retain(|delivery| {
            delivery.target != Some(target) && !delivery.task.is_finished()
        });
        let id = self.ids.lock().unwrap().get(&target).copied();
        if let Some(id) = id
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let task = runtime.spawn(close_owned(
                self.ids.clone(),
                self.status.clone(),
                target,
                id,
            ));
            self.deliveries.push(Delivery {
                target: Some(target),
                task,
            });
        }
    }
    pub(super) async fn shutdown(mut self) {
        for delivery in &mut self.deliveries {
            delivery.task.abort();
            let _ = (&mut delivery.task).await;
        }
        self.deliveries.clear();
        let ids = self.ids.lock().unwrap().clone();
        let mut closing = tokio::task::JoinSet::new();
        for (target, id) in ids {
            closing.spawn(close_owned(
                self.ids.clone(),
                self.status.clone(),
                target,
                id,
            ));
        }
        while closing.join_next().await.is_some() {}
    }
    pub(super) fn send(&mut self, target: Target, label: &str) {
        if !self.policy.lock().unwrap().allows() {
            return;
        }
        #[cfg(test)]
        {
            self.submitted += 1;
        }
        self.deliveries.retain(|delivery| {
            !delivery.task.is_finished() && delivery.target != Some(target)
        });
        if self.deliveries.len() >= 32 {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let status = self.status.clone();
        let sender = self.sender.clone();
        let ids = self.ids.clone();
        let label = label.to_owned();
        let policy = self.policy.clone();
        let task = runtime.spawn(async move {
            // 排队期间可能重新聚焦；实际执行投递前读取最新状态。
            if !policy.lock().unwrap().allows() {
                return;
            }
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(12),
                deliver(target, label, status.clone(), sender, ids.clone()),
            )
            .await;
            let error = match result {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(error),
                Err(_) => Some("桌面通知后端超时".into()),
            };
            let id = ids.lock().unwrap().get(&target).copied();
            if let Some(id) = id {
                close_owned(ids, status.clone(), target, id).await;
            }
            if let Some(error) = error {
                *status.lock().unwrap() = DesktopStatus::Unavailable(error);
            }
        });
        self.deliveries.push(Delivery {
            target: Some(target),
            task,
        });
    }
}
async fn close_owned(
    ids: Ids,
    status: Arc<Mutex<DesktopStatus>>,
    target: Target,
    id: u32,
) {
    if let Err(error) = finish_close(ids, target, id, close(id)).await {
        *status.lock().unwrap() = DesktopStatus::Unavailable(error);
    }
}
// 关闭成功前身份仍归平台状态；任务取消后 shutdown 可按原 ID 重试。
async fn finish_close(
    ids: Ids,
    target: Target,
    id: u32,
    closing: impl std::future::Future<Output = Result<(), String>>,
) -> Result<(), String> {
    closing.await?;
    let mut ids = ids.lock().unwrap();
    if ids.get(&target) == Some(&id) {
        ids.remove(&target);
    }
    Ok(())
}
#[cfg(target_os = "linux")]
async fn deliver(
    target: Target,
    label: String,
    status: Arc<Mutex<DesktopStatus>>,
    sender: tokio::sync::mpsc::Sender<Target>,
    ids: Ids,
) -> Result<(), String> {
    let replacement = ids.lock().unwrap().get(&target).copied().unwrap_or(0);
    let mut child = Command::new("notify-send")
        .args([
            "--app-name=magumu",
            "--print-id",
            "--wait",
            "--expire-time=8000",
            "--action=default=打开",
            "--replace-id",
            &replacement.to_string(),
            "--",
            "magumu",
            &label,
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("notify-send: {e}"))?;
    let mut lines =
        tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let id = lines
        .next_line()
        .await
        .map_err(|e| e.to_string())?
        .ok_or("桌面通知服务缺席或拒绝请求")?;
    let id = id.parse::<u32>().map_err(|_| "通知服务返回非法身份")?;
    if id == 0 {
        return Err("桌面通知服务拒绝请求：返回零身份".into());
    }
    ids.lock().unwrap().insert(target, id);
    *status.lock().unwrap() = DesktopStatus::Delivered;
    while let Some(line) = lines.next_line().await.map_err(|e| e.to_string())? {
        if line == "default" {
            let _ = sender.try_send(target);
        }
    }
    let result = child.wait().await.map_err(|e| e.to_string())?;
    if result.success() {
        Ok(())
    } else {
        Err(format!("notify-send退出：{result}"))
    }
}
#[cfg(not(target_os = "linux"))]
async fn deliver(
    _: Target,
    _: String,
    _: Arc<Mutex<DesktopStatus>>,
    _: tokio::sync::mpsc::Sender<Target>,
    _: Ids,
) -> Result<(), String> {
    Err("当前平台尚未接入桌面通知".into())
}

#[cfg(target_os = "linux")]
async fn close(id: u32) -> Result<(), String> {
    let mut command = Command::new("gdbus");
    command
        .args([
            "call",
            "--session",
            "--dest",
            "org.freedesktop.Notifications",
            "--object-path",
            "/org/freedesktop/Notifications",
            "--method",
            "org.freedesktop.Notifications.CloseNotification",
            &id.to_string(),
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        command.status(),
    )
    .await
    .map_err(|_| "桌面通知关闭超时".to_owned())?
    .map_err(|error| format!("gdbus: {error}"))?;
    if result.success() {
        Ok(())
    } else {
        Err(format!("桌面通知关闭失败：{result}"))
    }
}
#[cfg(not(target_os = "linux"))]
async fn close(_: u32) -> Result<(), String> {
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    #[tokio::test]
    async fn queued_notification_rechecks_focus_before_dispatch() {
        let mut platform = Platform::default();
        platform.configure(DesktopNotificationPolicy::Unfocused);
        platform.set_focused(false);
        platform.send(Target::Action(1), "queued");
        platform.set_focused(true);
        for delivery in &mut platform.deliveries {
            (&mut delivery.task).await.unwrap();
        }
        platform.deliveries.clear();
        assert_eq!(platform.status(), DesktopStatus::Idle);
        assert!(platform.ids.lock().unwrap().is_empty());
        platform.shutdown().await;
    }
    #[tokio::test]
    async fn notifications_cancelled_close_keeps_identity_until_completion() {
        let target = Target::Action(17);
        let ids: Ids = Arc::new(Mutex::new(BTreeMap::from([(target, 23)])));
        let (started, ready) = tokio::sync::oneshot::channel();
        let owned = ids.clone();
        let task = tokio::spawn(finish_close(owned, target, 23, async {
            let _ = started.send(());
            std::future::pending::<Result<(), String>>().await
        }));
        ready.await.unwrap();
        assert_eq!(ids.lock().unwrap().get(&target), Some(&23));
        task.abort();
        let _ = task.await;
        assert_eq!(ids.lock().unwrap().get(&target), Some(&23));
        finish_close(ids.clone(), target, 23, async { Ok(()) })
            .await
            .unwrap();
        assert!(ids.lock().unwrap().is_empty());
    }
    #[tokio::test]
    #[ignore = "显式连接当前 Linux 通知服务并触发自己的动作"]
    async fn notifications_linux_live_delivery_action_and_cleanup() {
        let mut platform = Platform::default();
        let target = Target::Action(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos() as u64,
        );
        platform.send(target, "2026-12-01 · 本地通知路由验收");
        let id =
            tokio::time::timeout(std::time::Duration::from_secs(4), async {
                loop {
                    if let Some(id) =
                        platform.ids.lock().unwrap().get(&target).copied()
                    {
                        break id;
                    }
                    assert!(
                        !matches!(
                            platform.status(),
                            DesktopStatus::Unavailable(_)
                        ),
                        "{:?}",
                        platform.status()
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(10))
                        .await;
                }
            })
            .await
            .unwrap();
        assert_eq!(platform.status(), DesktopStatus::Delivered);
        let result = Command::new("makoctl")
            .args(["invoke", "-n", &id.to_string(), "default"])
            .status()
            .await
            .unwrap();
        assert!(result.success());
        let activated = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            platform.receiver.recv(),
        )
        .await
        .unwrap();
        assert_eq!(activated, Some(target));
        tokio::time::timeout(std::time::Duration::from_secs(4), async {
            loop {
                if !platform.ids.lock().unwrap().contains_key(&target) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        // 下一阶段重新发送后立即关闭，shutdown 接管在途关闭身份。
        platform.send(target, "2026-12-01 · 关闭竞争验收");
        let race_id =
            tokio::time::timeout(std::time::Duration::from_secs(4), async {
                loop {
                    if let Some(id) =
                        platform.ids.lock().unwrap().get(&target).copied()
                    {
                        break id;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10))
                        .await;
                }
            })
            .await
            .unwrap();
        let ids = platform.ids.clone();
        platform.close(target);
        platform.shutdown().await;
        assert!(ids.lock().unwrap().is_empty());
        let listed = Command::new("makoctl")
            .args(["list", "-j"])
            .output()
            .await
            .unwrap();
        assert!(listed.status.success());
        let listed: serde_json::Value =
            serde_json::from_slice(&listed.stdout).unwrap();
        assert!(!contains_notification(&listed, race_id));
    }
    fn contains_notification(value: &serde_json::Value, id: u32) -> bool {
        match value {
            serde_json::Value::Array(items) => {
                items.iter().any(|item| contains_notification(item, id))
            }
            serde_json::Value::Object(fields) => {
                fields.get("id").and_then(|value| value.as_u64())
                    == Some(u64::from(id))
                    || fields
                        .values()
                        .any(|item| contains_notification(item, id))
            }
            _ => false,
        }
    }
    #[tokio::test]
    #[ignore = "由外层进程显式传入无效会话总线"]
    async fn notifications_linux_unavailable_is_observable() {
        let mut platform = Platform::default();
        platform.send(Target::Action(0), "本地服务缺席验收");
        tokio::time::timeout(std::time::Duration::from_secs(4), async {
            loop {
                if matches!(platform.status(), DesktopStatus::Unavailable(_)) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        platform.shutdown().await;
    }
}
