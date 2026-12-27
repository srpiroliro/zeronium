pub(crate) mod companions;
mod providers;
mod session;
mod voice;
pub use voice::*;
mod types;

use std::sync::Arc;

use zeronium_client as zc;

pub use session::*;
pub use types::*;

#[uniffi::export(with_foreign)]
pub trait ClientListener: Send + Sync {
    fn on_event(&self, event: ClientEvent);
}

struct ListenerBridge(Arc<dyn ClientListener>);

impl zc::ClientListener for ListenerBridge {
    fn on_event(&self, event: zc::ClientEvent) {
        self.0.on_event(event.into());
    }
}

#[uniffi::export(with_foreign)]
pub trait UploadProgress: Send + Sync {
    fn on_progress(&self, fraction: f64);
}

async fn on_runtime<T, F>(fut: F) -> CoreResult<T>
where
    F: std::future::Future<Output = Result<T, zc::ClientError>> + Send + 'static,
    T: Send + 'static,
{
    zc::runtime::run(fut).await.map_err(Into::into)
}

#[derive(uniffi::Object)]
pub struct CoreClient {
    pub(crate) client: zc::Client,
}

#[allow(dead_code)]
impl CoreClient {
    pub fn client(&self) -> &zc::Client {
        &self.client
    }

    pub fn session_handle(&self, chat_id: &str) -> Option<zc::SessionHandle> {
        self.client.open_session(chat_id).ok()
    }
}

#[uniffi::export]
impl CoreClient {
    #[uniffi::constructor]
    pub fn new(
        config: CoreConfig,
        credentials: Credentials,
        listener: Arc<dyn ClientListener>,
    ) -> CoreResult<Arc<Self>> {
        let client = zc::Client::new(
            config.into(),
            credentials.into(),
            Arc::new(ListenerBridge(listener)),
        )?;
        Ok(Arc::new(Self { client }))
    }

    pub fn is_demo(&self) -> bool {
        self.client.is_demo()
    }

    pub fn device_id(&self) -> String {
        self.client.device_id().to_owned()
    }

    pub fn user_id(&self) -> String {
        self.client.user_id().to_owned()
    }

    pub fn org_id(&self) -> String {
        self.client.org_id().to_owned()
    }

    pub fn shutdown(&self) {
        self.client.shutdown();
    }

    pub fn workspace_revision(&self) -> u64 {
        self.client.workspace().revision
    }

    pub fn workspace(&self) -> WorkspaceSnapshot {
        (&*self.client.workspace()).into()
    }

    pub fn front_page(&self) -> FrontPage {
        (&self.client.workspace().front).into()
    }

    pub fn projects(&self) -> Vec<ProjectView> {
        self.client
            .workspace()
            .projects
            .iter()
            .map(Into::into)
            .collect()
    }

    pub fn project(&self, space_id: String) -> Option<ProjectView> {
        self.client.workspace().project(&space_id).map(Into::into)
    }

    pub fn projectless_sessions(&self) -> Vec<SessionRow> {
        rows(&self.client.workspace().projectless)
    }

    pub fn pull_requests(&self) -> PullRequestGroups {
        (&self.client.workspace().pull_requests).into()
    }

    pub fn archived_sessions(&self) -> Vec<SessionRow> {
        rows(&self.client.workspace().archived)
    }

    pub fn devices(&self) -> Vec<DeviceView> {
        self.client
            .workspace()
            .devices
            .iter()
            .map(Into::into)
            .collect()
    }

    pub fn execution_devices(&self) -> Vec<DeviceView> {
        self.client
            .workspace()
            .execution_devices()
            .iter()
            .map(Into::into)
            .collect()
    }

    pub fn session_row(&self, chat_id: String) -> Option<SessionRow> {
        self.client
            .workspace()
            .session(&chat_id)
            .map(|r| (&**r).into())
    }

    pub fn child_sessions(&self, parent_id: String) -> Vec<SessionRow> {
        rows(self.client.workspace().children(&parent_id))
    }

    pub fn session_config(&self, chat_id: String) -> Option<ChatConfig> {
        self.client
            .session_config(&chat_id)
            .as_ref()
            .map(Into::into)
    }

    pub fn search(&self, query: String, limit: u32) -> Vec<SearchHit> {
        self.client
            .search(&query, limit as usize)
            .iter()
            .map(Into::into)
            .collect()
    }

    pub fn connectivity(&self) -> Connectivity {
        self.client.connectivity().into()
    }

    pub fn create_session(&self, new_session: NewSession) -> CoreResult<String> {
        Ok(self.client.create_session(new_session.try_into()?)?)
    }

    pub fn archive_session(&self, chat_id: String) -> CoreResult<()> {
        Ok(self.client.archive_session(&chat_id)?)
    }

    pub fn unarchive_session(&self, chat_id: String) -> CoreResult<()> {
        Ok(self.client.unarchive_session(&chat_id)?)
    }

    pub fn sleep_session(&self, chat_id: String, until_ms: Option<i64>) -> CoreResult<()> {
        Ok(self.client.sleep_session(&chat_id, until_ms)?)
    }

    pub async fn stop_waiting(&self, chat_id: String) -> CoreResult<bool> {
        let client = self.client.clone();
        on_runtime(async move { client.stop_waiting(&chat_id).await }).await
    }

    /// Answers a `request_secret` card (`UserInputQuestion.secret`): the values go straight
    /// to the chat's device, never through the chat. Decline with `respond_input` and no answers.
    pub async fn answer_secret_request(
        &self,
        chat_id: String,
        request_id: String,
        values: std::collections::HashMap<String, String>,
    ) -> CoreResult<()> {
        let client = self.client.clone();
        let values = values.into_iter().collect();
        on_runtime(async move { client.answer_secret_request(&chat_id, &request_id, values).await }).await
    }

    pub fn rename_session(&self, chat_id: String, title: String) -> CoreResult<()> {
        Ok(self.client.rename_session(&chat_id, &title)?)
    }

    pub fn mark_seen(&self, chat_id: String) {
        self.client.mark_seen(&chat_id);
    }

    pub fn set_session_config(&self, chat_id: String, config: ChatConfig) -> CoreResult<()> {
        let mut config: zc::ChatConfig = config.try_into()?;
        if let Some(current) = self.client.session_config(&chat_id) {
            config.access = current.access;
            config.plan = current.plan;
        }
        Ok(self.client.set_session_config(&chat_id, &config)?)
    }

    pub fn delete_session(&self, chat_id: String) -> CoreResult<()> {
        Ok(self.client.delete_session(&chat_id)?)
    }

    pub fn pin_session(&self, chat_id: String) -> CoreResult<()> {
        Ok(self.client.pin_session(&chat_id)?)
    }

    pub fn pin_session_at(
        &self,
        chat_id: String,
        after: Option<String>,
        before: Option<String>,
    ) -> CoreResult<()> {
        Ok(self.client.pin_session_at(&chat_id, after, before)?)
    }

    pub fn unpin_session(&self, chat_id: String) -> CoreResult<()> {
        Ok(self.client.unpin_session(&chat_id)?)
    }

    pub fn move_pin(
        &self,
        chat_id: String,
        after: Option<String>,
        before: Option<String>,
    ) -> CoreResult<()> {
        Ok(self.client.move_pin(&chat_id, after, before)?)
    }

    pub fn create_section(&self, name: String) -> CoreResult<String> {
        Ok(self.client.create_section(&name)?)
    }

    pub fn rename_section(&self, section_id: String, name: String) -> CoreResult<()> {
        Ok(self.client.rename_section(&section_id, &name)?)
    }

    pub fn delete_section(&self, section_id: String) -> CoreResult<()> {
        Ok(self.client.delete_section(&section_id)?)
    }

    pub fn set_section_collapsed(&self, section_id: String, collapsed: bool) -> CoreResult<()> {
        Ok(self.client.set_section_collapsed(&section_id, collapsed)?)
    }

    pub fn assign_section(&self, chat_id: String, section_id: Option<String>) -> CoreResult<()> {
        Ok(self.client.assign_section(&chat_id, section_id)?)
    }

    pub fn place_session(
        &self,
        chat_id: String,
        section_id: Option<String>,
        after: Option<String>,
        before: Option<String>,
    ) -> CoreResult<()> {
        Ok(self
            .client
            .place_session(&chat_id, section_id, after, before)?)
    }

    pub async fn create_project(
        &self,
        device_id: String,
        path: String,
        git_detected: bool,
    ) -> CoreResult<String> {
        let client = self.client.clone();
        on_runtime(async move { client.create_project(&device_id, &path, git_detected).await })
            .await
    }

    pub fn rename_project(&self, space_id: String, name: Option<String>) -> CoreResult<()> {
        Ok(self.client.rename_project(&space_id, name.as_deref())?)
    }

    pub fn delete_project(&self, space_id: String) -> CoreResult<()> {
        Ok(self.client.delete_project(&space_id)?)
    }

    pub async fn switch_session_ref(&self, chat_id: String, reference: RepoRef) -> CoreResult<()> {
        let client = self.client.clone();
        on_runtime(async move { client.switch_session_ref(&chat_id, reference.into()).await }).await
    }

    pub fn open_session(&self, chat_id: String) -> CoreResult<Arc<SessionHandle>> {
        Ok(SessionHandle::new(self.client.open_session(&chat_id)?))
    }

    pub fn session(&self, chat_id: String) -> Option<Arc<SessionHandle>> {
        self.client.session(&chat_id).map(SessionHandle::new)
    }

    pub fn close_session(&self, chat_id: String) {
        self.client.close_session(&chat_id);
    }

    pub fn preload_sessions(&self) {
        self.client.preload_sessions();
    }

    pub async fn list_harnesses(&self, device_id: String) -> Vec<HarnessInfo> {
        let client = self.client.clone();
        on_runtime(async move { Ok(client.list_harnesses(&device_id).await) })
            .await
            .unwrap_or_else(|_| zc::catalog::fallback_harnesses())
            .into_iter()
            .map(Into::into)
            .collect()
    }

    pub async fn list_models(&self, device_id: String, harness: String) -> Vec<ModelInfo> {
        let client = self.client.clone();
        let fallback = harness.clone();
        on_runtime(async move { Ok(client.list_models(&device_id, &harness).await) })
            .await
            .unwrap_or_else(|_| zc::catalog::fallback_models(&fallback))
            .into_iter()
            .map(Into::into)
            .collect()
    }

    /// The MCP servers and skills a chat's agent carries, asked of the device
    /// that runs the chat. Fetch it when the person opens the context sheet.
    pub async fn chat_context(&self, device_id: String, chat_id: String) -> CoreResult<ChatContextInfo> {
        let client = self.client.clone();
        let context = on_runtime(async move { client.chat_context(&device_id, &chat_id).await }).await?;
        Ok(context.into())
    }

    pub async fn list_refs(
        &self,
        device_id: String,
        repo_path: String,
    ) -> CoreResult<Vec<RepoRef>> {
        let client = self.client.clone();
        let refs =
            on_runtime(async move { client.list_refs(&device_id, &repo_path).await }).await?;
        Ok(refs.into_iter().map(Into::into).collect())
    }

    pub async fn search_files(
        &self,
        device_id: String,
        chat_id: Option<String>,
        space_id: Option<String>,
        query: String,
    ) -> CoreResult<Vec<FileMatch>> {
        let client = self.client.clone();
        let files = on_runtime(async move { client.search_files(&device_id, chat_id, space_id, &query).await }).await?;
        Ok(files
            .into_iter()
            .map(|f| FileMatch {
                path: f.path,
                is_dir: f.is_dir,
            })
            .collect())
    }

    pub async fn list_folders(
        &self,
        device_id: String,
        path: Option<String>,
    ) -> CoreResult<FolderListing> {
        let client = self.client.clone();
        Ok(
            on_runtime(async move { client.list_folders(&device_id, path).await })
                .await?
                .into(),
        )
    }

    pub async fn switch_ref(
        &self,
        device_id: String,
        repo_path: String,
        ref_name: String,
    ) -> CoreResult<()> {
        let client = self.client.clone();
        on_runtime(async move { client.switch_ref(&device_id, &repo_path, &ref_name).await }).await
    }

    pub async fn create_worktree(
        &self,
        device_id: String,
        space_id: String,
        repo_path: String,
        base: String,
    ) -> CoreResult<String> {
        let client = self.client.clone();
        on_runtime(async move {
            client
                .create_worktree(&device_id, &space_id, &repo_path, &base)
                .await
        })
        .await
    }

    pub async fn upload_attachment(
        &self,
        device_id: String,
        name: String,
        data: Vec<u8>,
        progress: Option<Arc<dyn UploadProgress>>,
    ) -> CoreResult<String> {
        let client = self.client.clone();
        let progress: Option<zc::rpc::ProgressFn> = progress
            .map(|p| Arc::new(move |fraction: f64| p.on_progress(fraction)) as zc::rpc::ProgressFn);
        on_runtime(async move {
            client
                .upload_attachment(&device_id, &name, data, progress)
                .await
        })
        .await
    }

    pub async fn read_attachment(&self, device_id: String, path: String) -> CoreResult<Vec<u8>> {
        let client = self.client.clone();
        let bytes =
            on_runtime(async move { client.read_attachment(&device_id, &path).await }).await?;
        Ok(bytes.as_ref().clone())
    }

    /// A project's picture from its own folder (its repository's app icon or logo),
    /// or `None` when it has none. Throws when the project's device can't be asked.
    pub async fn project_artwork(&self, space_id: String) -> CoreResult<Option<Vec<u8>>> {
        let client = self.client.clone();
        on_runtime(async move { client.project_artwork(&space_id).await }).await
    }

    pub fn set_network_online(&self, online: bool) {
        self.client.set_network_online(online);
    }

    pub fn network_path_changed(&self) {
        self.client.network_path_changed();
    }

    pub fn warm_direct(&self, chat_id: String) {
        self.client.warm_direct(&chat_id);
    }

    pub fn on_foreground(&self) {
        self.client.on_foreground();
    }

    pub fn on_background(&self) {
        self.client.on_background();
    }

    pub fn on_background_idle(&self) {
        self.client.on_background_idle();
    }

    /// Low Power Mode, a hot device or an inactive app: every rate the core
    /// picks (transcript refresh, layout passes, visual frames, disk writes)
    /// drops to its saving value until this is turned off again.
    pub fn set_energy_saver(&self, on: bool) {
        zc::energy::set_saver(on);
    }

    pub async fn peer_info_json(&self) -> CoreResult<String> {
        let client = self.client.clone();
        on_runtime(async move {
            let info = client.peer_info().await?;
            serde_json::to_string(&info).map_err(|e| zc::ClientError::Internal(e.to_string()))
        })
        .await
    }

    pub async fn create_pairing_json(
        &self,
        ttl_secs: Option<u64>,
        label: Option<String>,
    ) -> CoreResult<String> {
        let client = self.client.clone();
        on_runtime(async move {
            let bundle = client.create_pairing(ttl_secs, label).await?;
            serde_json::to_string(&bundle).map_err(|e| zc::ClientError::Internal(e.to_string()))
        })
        .await
    }

    pub async fn redeem_pairing_json(&self, uri: String) -> CoreResult<String> {
        let client = self.client.clone();
        on_runtime(async move {
            let peer = client.redeem_pairing(&uri).await?;
            serde_json::to_string(&peer).map_err(|e| zc::ClientError::Internal(e.to_string()))
        })
        .await
    }

    pub fn list_peers_json(&self) -> CoreResult<String> {
        let peers = with_synced_names(self.client.list_peers(), &self.client.workspace().devices);
        serde_json::to_string(&peers).map_err(|e| CoreError::Internal { message: e.to_string() })
    }

    pub fn add_peer_route_json(
        &self,
        device_id: String,
        addr: String,
        port: Option<u16>,
    ) -> CoreResult<String> {
        let peer = self.client.add_peer_route(&device_id, &addr, port)?;
        serde_json::to_string(&peer).map_err(|e| CoreError::Internal { message: e.to_string() })
    }

    pub fn remove_peer_route_json(&self, device_id: String, route_id: String) -> CoreResult<String> {
        let peer = self.client.remove_peer_route(&device_id, &route_id)?;
        serde_json::to_string(&peer).map_err(|e| CoreError::Internal { message: e.to_string() })
    }

    pub fn remove_peer(&self, device_id: String) -> CoreResult<bool> {
        Ok(self.client.remove_peer(&device_id)?)
    }

    pub fn retry_peer(&self, device_id: String) {
        self.client.retry_peer(&device_id);
    }

    pub fn list_remote_previews_json(&self) -> CoreResult<String> {
        serde_json::to_string(&self.client.remote_previews())
            .map_err(|e| CoreError::Internal { message: e.to_string() })
    }

    pub async fn fetch_peer_blob(&self, device_id: String, blob_ref: String) -> CoreResult<Vec<u8>> {
        let client = self.client.clone();
        on_runtime(async move { client.fetch_peer_blob(&device_id, &blob_ref).await }).await
    }
}

#[uniffi::export]
pub fn fallback_harnesses() -> Vec<HarnessInfo> {
    zc::catalog::fallback_harnesses()
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn fallback_models(harness: String) -> Vec<ModelInfo> {
    zc::catalog::fallback_models(&harness)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn harness_label(harness: String) -> String {
    zc::catalog::harness_label(&harness)
}

#[uniffi::export]
pub fn model_label(harness: String, model: String) -> String {
    zc::catalog::model_label(&harness, &model)
}

#[uniffi::export]
pub fn reasoning_label(level: String) -> String {
    zc::catalog::reasoning_label(&level)
}

#[uniffi::export]
pub fn relative_time_label(at_ms: i64, now_ms: i64) -> String {
    zc::relative_time_label(at_ms, now_ms)
}

#[uniffi::export]
pub fn project_color_index(space_path: String) -> u32 {
    zc::project_color_index(&space_path)
}

#[uniffi::export]
pub fn project_color_count() -> u32 {
    zc::workspace::PROJECT_COLOR_COUNT
}

#[uniffi::export]
pub fn project_truchet_tile(seed: String, hue: Option<String>) -> TruchetTile {
    zeronium_proto::truchet_tile(&seed, hue.as_deref()).into()
}

#[uniffi::export]
pub fn parse_user_message(content: String) -> ParsedUserMessage {
    zc::attachments::parse_user_message(&content).into()
}

#[uniffi::export]
pub fn max_attachment_bytes() -> u64 {
    zc::attachments::MAX_ATTACHMENT_BYTES as u64
}

/// A paired device shows the name it has across devices (the one renamed in Settings →
/// Devices on a desktop) rather than the one it announces itself when it connects.
fn with_synced_names(
    mut peers: Vec<zc::PeerSnapshot>,
    devices: &[zc::DeviceView],
) -> Vec<zc::PeerSnapshot> {
    for peer in &mut peers {
        if let Some(device) = devices
            .iter()
            .find(|d| d.id == peer.device_id && !d.name.trim().is_empty())
        {
            peer.name = device.name.clone();
        }
    }
    peers
}


#[cfg(test)]
mod synced_name_tests {
    use super::*;

    fn peer(id: &str, name: &str) -> zc::PeerSnapshot {
        zc::PeerSnapshot {
            device_id: id.into(),
            name: name.into(),
            platform: "linux".into(),
            fingerprint: String::new(),
            routes: Vec::new(),
            suppressed_routes: Vec::new(),
            paired_at_ms: 0,
            last_seen_ms: None,
            enabled: true,
            access: zeronium_client::PeerAccess::Full,
            status: zc::PeerStatus::Disabled,
        }
    }

    fn device(id: &str, name: &str) -> zc::DeviceView {
        zc::DeviceView {
            id: id.into(),
            name: name.into(),
            platform: "linux".into(),
            online: true,
            last_seen_ms: None,
            version: None,
            capabilities: Vec::new(),
            is_execution_host: true,
            is_self: false,
            session_count: 0,
        }
    }

    #[test]
    fn paired_devices_show_their_synced_names() {
        let peers = vec![peer("box", "box"), peer("mac", "imperium"), peer("blank", "own")];
        let devices = [device("box", "Build server"), device("blank", "  ")];
        let names: Vec<String> = with_synced_names(peers, &devices)
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, ["Build server", "imperium", "own"]);
    }
}
