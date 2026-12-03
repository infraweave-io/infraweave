use anyhow::Result;

use super::state::{
    claim_builder_state::ClaimBuilderState, detail_state::DetailState, events_state::EventsState,
    modal_state::ModalState, search_state::SearchState, stack_builder_state::StackBuilderState,
    view_state::ViewState,
};
use super::utils::NavItem;
use crate::current_region_handler;
use env_defs::{CloudProvider, CloudProviderCommon, ModuleResp};
use http_client::is_http_mode_enabled;

// Re-export EventsLogView for backward compatibility with existing code
pub use super::state::events_state::EventsLogView;

#[derive(Debug, Clone, PartialEq)]
pub enum View {
    Modules,
    Stacks,
    Policies,
    Deployments,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PendingAction {
    None,
    LoadModules,
    LoadStacks,
    LoadDeployments,
    ShowModuleDetail(usize),
    ShowStackDetail(usize),
    ShowDeploymentDetail(usize),
    ShowModuleVersions(usize),
    ShowStackVersions(usize),
    LoadModalVersions,
    ShowDeploymentEvents(usize),
    LoadJobLogs(String),
    LoadChangeRecord(String, String, String, String), // job_id, environment, deployment_id, change_type
    ReapplyDeployment(usize),
    DestroyDeployment(usize),
    ReloadCurrentDeploymentDetail,
    SaveClaimToFile,
    RunClaimFromBuilder,
    OpenStackBuilder,
    SaveStackToFile,
}

#[derive(Debug, Clone)]
pub struct Module {
    pub module: String,
    pub module_name: String,
    pub version: String,
    pub track: String,
    pub reference: String,
    pub timestamp: String,
    pub deprecated: bool,
    pub deprecated_message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct GroupedModule {
    pub module: String,
    pub module_name: String,
    pub stable_version: Option<String>,
    pub rc_version: Option<String>,
    pub beta_version: Option<String>,
    pub alpha_version: Option<String>,
    pub dev_version: Option<String>,
    pub has_deprecated: bool,
    pub stable_deprecated: bool,
    pub rc_deprecated: bool,
    pub beta_deprecated: bool,
    pub alpha_deprecated: bool,
    pub dev_deprecated: bool,
}

#[derive(Debug, Clone)]
pub struct Deployment {
    pub status: String,
    pub deployment_id: String,
    pub project_id: String,
    pub region: String,
    pub module: String,
    pub module_version: String,
    pub environment: String,
    pub epoch: u128,
    pub timestamp: String,
    pub reference: String,
}

/// Main application state
///
/// This struct is in transition to a composition-based architecture.
/// State modules (view_state, detail_state, etc.) are the new approach,
/// while individual fields are kept for backward compatibility during migration.
///
/// Eventually, all access should go through the state modules for better
/// testability and maintainability.
pub struct App {
    // ==================== CORE APP STATE ====================
    pub should_quit: bool,
    pub current_view: View,
    pub is_loading: bool,
    pub loading_message: String,
    pub pending_action: PendingAction,
    pub project_id: String,
    pub region: String,

    // Filters
    pub available_projects: Vec<String>,
    pub available_regions: Vec<String>,
    pub selected_project_filter: Option<String>,
    pub selected_region_filter: Option<String>,
    pub project_selection_made: bool,

    // Cache
    pub projects_cache: Option<Vec<env_defs::ProjectData>>,
    pub pending_deployment_requests: usize,

    // ==================== BACKGROUND TASKS ====================
    pub background_sender:
        Option<tokio::sync::mpsc::UnboundedSender<crate::tui::background::BackgroundMessage>>,

    // ==================== STATE MODULES (NEW) ====================
    // These are the future - use these in new code!
    pub view_state: ViewState,
    pub detail_state: DetailState,
    pub events_state: EventsState,
    pub modal_state: ModalState,
    pub search_state: SearchState,
    pub claim_builder_state: ClaimBuilderState,
    pub stack_builder_state: StackBuilderState,

    // ==================== LEGACY FIELDS (TRANSITIONING) ====================
    // These are kept for backward compatibility during migration.
    // New code should use the state modules above instead.
    // TODO: Remove these once all code is migrated to use state modules.

    // View state fields (use view_state instead)
    pub selected_index: usize,
    pub modules: Vec<Module>,
    pub stacks: Vec<Module>,
    pub deployments: Vec<Deployment>,
    pub current_track: String,
    pub available_tracks: Vec<String>,
    pub selected_track_index: usize,
    pub last_track_switch: Option<std::time::Instant>,

    // Detail state fields (use detail_state instead)
    pub showing_detail: bool,
    pub detail_content: String,
    pub detail_module: Option<ModuleResp>,
    pub detail_stack: Option<ModuleResp>,
    pub detail_deployment: Option<env_defs::DeploymentResp>,
    pub detail_nav_items: Vec<NavItem>,
    pub detail_browser_index: usize,
    pub detail_focus_right: bool,
    pub detail_scroll: u16,
    pub detail_visible_lines: u16,
    pub detail_total_lines: u16,
    pub detail_wrap_text: bool,

    // Search state fields (use search_state instead)
    pub search_mode: bool,
    pub search_query: String,

    // Modal state fields (use modal_state instead)
    pub showing_versions_modal: bool,
    pub modal_module_name: String,
    pub modal_track: String,
    pub modal_track_index: usize,
    pub modal_available_tracks: Vec<String>,
    pub modal_versions: Vec<Module>,
    pub modal_selected_index: usize,
    pub showing_confirmation: bool,
    pub confirmation_message: String,
    pub confirmation_deployment_index: Option<usize>,
    pub confirmation_action: PendingAction,

    // Events state fields (use events_state instead)
    pub showing_events: bool,
    pub events_deployment_id: String,
    pub events_data: Vec<env_defs::EventData>,
    pub events_browser_index: usize,
    pub events_scroll: u16,
    pub events_focus_right: bool,
    pub events_logs: Vec<env_defs::LogData>,
    pub events_current_job_id: String,
    pub events_log_view: EventsLogView,
    pub change_records: std::collections::HashMap<String, env_defs::InfraChangeRecord>,
}

impl App {
    pub fn new() -> Self {
        // Initialize state modules
        let view_state = ViewState::new();
        let detail_state = DetailState::new();
        let events_state = EventsState::new();
        let modal_state = ModalState::new();
        let search_state = SearchState::new();
        let claim_builder_state = ClaimBuilderState::new();
        let stack_builder_state = StackBuilderState::new();

        // Get project ID and region from OnceCell globals
        let project_id = env_common::logic::PROJECT_ID
            .get()
            .cloned()
            .unwrap_or_else(|| "unknown".to_string());
        let region = env_common::logic::REGION
            .get()
            .cloned()
            .unwrap_or_else(|| "unknown".to_string());

        Self {
            // Core app state
            should_quit: false,
            current_view: View::Modules,
            is_loading: false,
            loading_message: String::new(),
            pending_action: PendingAction::LoadModules,
            project_id,
            region,

            // Filters
            available_projects: Vec::new(),
            available_regions: Vec::new(),
            selected_project_filter: None,
            selected_region_filter: None,
            project_selection_made: false,
            projects_cache: None,
            pending_deployment_requests: 0,

            // Background tasks
            background_sender: None,

            // State modules (new architecture)
            view_state,
            detail_state,
            events_state,
            modal_state,
            search_state,
            claim_builder_state,
            stack_builder_state,

            // Legacy fields - initialized from defaults for backward compatibility
            // View state
            selected_index: 0,
            modules: Vec::new(),
            stacks: Vec::new(),
            deployments: Vec::new(),
            current_track: "all".to_string(),
            available_tracks: vec![
                "all".to_string(),
                "stable".to_string(),
                "rc".to_string(),
                "beta".to_string(),
                "alpha".to_string(),
                "dev".to_string(),
            ],
            selected_track_index: 0,
            last_track_switch: None,

            // Detail state
            showing_detail: false,
            detail_content: String::new(),
            detail_module: None,
            detail_stack: None,
            detail_deployment: None,
            detail_nav_items: Vec::new(),
            detail_browser_index: 0,
            detail_focus_right: false,
            detail_scroll: 0,
            detail_visible_lines: 0,
            detail_total_lines: 0,
            detail_wrap_text: true,

            // Search state
            search_mode: false,
            search_query: String::new(),

            // Modal state
            showing_versions_modal: false,
            modal_module_name: String::new(),
            modal_track: String::new(),
            modal_track_index: 0,
            modal_available_tracks: Vec::new(),
            modal_versions: Vec::new(),
            modal_selected_index: 0,
            showing_confirmation: false,
            confirmation_message: String::new(),
            confirmation_deployment_index: None,
            confirmation_action: PendingAction::None,

            // Events state
            showing_events: false,
            events_deployment_id: String::new(),
            events_data: Vec::new(),
            events_browser_index: 0,
            events_scroll: 0,
            events_focus_right: false,
            events_logs: Vec::new(),
            events_current_job_id: String::new(),
            events_log_view: EventsLogView::Events,
            change_records: std::collections::HashMap::new(),
        }
    }

    pub fn set_background_sender(
        &mut self,
        sender: tokio::sync::mpsc::UnboundedSender<crate::tui::background::BackgroundMessage>,
    ) {
        self.background_sender = Some(sender);
    }

    pub fn process_background_message(
        &mut self,
        message: crate::tui::background::BackgroundMessage,
    ) {
        use crate::tui::background::BackgroundMessage;

        match message {
            BackgroundMessage::ModulesLoaded(result) => {
                match result {
                    Ok(modules) => {
                        self.modules = modules;
                        self.view_state.modules = self.modules.clone();
                    }
                    Err(e) => {
                        eprintln!("Failed to load modules: {}", e);
                    }
                }
                self.clear_loading();
            }
            BackgroundMessage::StacksLoaded(result) => {
                match result {
                    Ok(stacks) => {
                        self.stacks = stacks;
                        self.view_state.stacks = self.stacks.clone();
                    }
                    Err(e) => {
                        eprintln!("Failed to load stacks: {}", e);
                    }
                }
                self.clear_loading();
            }
            BackgroundMessage::DeploymentsLoaded(result) => {
                match result {
                    Ok(mut deployments) => {
                        // Sort by epoch (newest first)
                        deployments.sort_by_key(|deployment| std::cmp::Reverse(deployment.epoch));

                        // Preserve user's selection by deployment_id during refresh
                        let selected_deployment_id = if self.selected_index < self.deployments.len()
                        {
                            Some(self.deployments[self.selected_index].deployment_id.clone())
                        } else {
                            None
                        };

                        self.deployments = deployments;
                        self.view_state.deployments = self.deployments.clone();

                        // Restore selection to the same deployment if it still exists
                        if let Some(deployment_id) = selected_deployment_id {
                            if let Some(new_index) = self
                                .deployments
                                .iter()
                                .position(|d| d.deployment_id == deployment_id)
                            {
                                self.selected_index = new_index;
                            } else {
                                // If deployment no longer exists, keep selection within bounds
                                self.selected_index = self
                                    .selected_index
                                    .min(self.deployments.len().saturating_sub(1));
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("Failed to load deployments: {}", e);
                    }
                }
                self.clear_loading();
            }
            BackgroundMessage::DeploymentsBatchLoaded(result) => {
                match result {
                    Ok(batch) => {
                        self.process_deployment_batch(batch);
                    }
                    Err(e) => {
                        eprintln!("Failed to load deployment batch: {}", e);
                    }
                }

                if self.pending_deployment_requests > 0 {
                    self.pending_deployment_requests -= 1;
                }

                if self.pending_deployment_requests == 0 {
                    self.clear_loading();
                }
            }
            BackgroundMessage::ProjectsLoaded(result) => match result {
                Ok(projects) => {
                    self.projects_cache = Some(projects);
                }
                Err(e) => {
                    eprintln!("Failed to preload projects: {}", e);
                }
            },
            BackgroundMessage::JobLogsLoaded(result) => {
                match result {
                    Ok((job_id, logs)) => {
                        self.events_logs = logs;
                        self.events_current_job_id = job_id;
                        self.events_state.events_logs = self.events_logs.clone();
                        self.events_state.events_current_job_id =
                            self.events_current_job_id.clone();
                    }
                    Err(e) => {
                        eprintln!("Failed to load logs: {}", e);
                        self.events_logs.clear();
                    }
                }
                self.clear_loading();
            }
            BackgroundMessage::ChangeRecordLoaded(result) => {
                match result {
                    Ok((job_id, change_record)) => {
                        self.change_records
                            .insert(job_id.clone(), change_record.clone());
                        self.events_state
                            .change_records
                            .insert(job_id, change_record);
                    }
                    Err(e) => {
                        eprintln!("Failed to load change record: {}", e);
                    }
                }
                self.clear_loading();
            }
            BackgroundMessage::DeploymentEventsLoaded(result) => {
                match result {
                    Ok((deployment_id, _environment, events)) => {
                        self.events_deployment_id = deployment_id;
                        self.events_data = events;
                        self.events_state.events_deployment_id = self.events_deployment_id.clone();
                        self.events_state.events_data = self.events_data.clone();
                        self.showing_events = true;
                        self.events_state.showing_events = true;
                        self.events_browser_index = 0;
                        self.events_state.events_browser_index = 0;
                        self.events_scroll = 0;
                        self.events_state.events_scroll = 0;
                        self.events_focus_right = false;
                        self.events_state.events_focus_right = false;
                    }
                    Err(e) => {
                        eprintln!("Failed to load deployment events: {}", e);
                    }
                }
                self.clear_loading();
            }
            BackgroundMessage::DeploymentDetailLoaded(result) => {
                match result {
                    Ok(deployment) => {
                        if let Some(detail) = deployment {
                            // Preserve current UI state
                            let current_browser_index = self.detail_browser_index;
                            let current_scroll = self.detail_scroll;
                            let current_focus_right = self.detail_focus_right;

                            // Build navigation items for this deployment
                            use super::utils::build_deployment_nav_items;
                            let nav_items = build_deployment_nav_items(&detail);
                            let content = serde_json::to_string_pretty(&detail).unwrap_or_default();

                            // Update detail_state
                            self.detail_state.show_deployment(
                                detail.clone(),
                                nav_items.clone(),
                                content.clone(),
                            );

                            // Update legacy fields for backward compatibility
                            self.detail_nav_items = nav_items;
                            self.detail_deployment = Some(detail);
                            self.detail_content = content;
                            self.showing_detail = true;

                            // Restore UI state
                            self.detail_browser_index = current_browser_index;
                            self.detail_scroll = current_scroll;
                            self.detail_focus_right = current_focus_right;
                        } else {
                            self.detail_state
                                .show_message("Deployment not found".to_string());
                            self.detail_content = "Deployment not found".to_string();
                            self.detail_deployment = None;
                            self.detail_nav_items = Vec::new();
                            self.showing_detail = true;
                        }
                    }
                    Err(e) => {
                        eprintln!("Failed to load deployment detail: {}", e);
                    }
                }
                self.clear_loading();
            }
            // Handle other message types as needed
            _ => {
                // For now, just clear loading for unhandled messages
                self.clear_loading();
            }
        }
    }

    pub fn set_loading(&mut self, message: &str) {
        self.is_loading = true;
        self.loading_message = message.to_string();
    }

    pub fn clear_loading(&mut self) {
        self.is_loading = false;
        self.loading_message.clear();
    }

    pub fn schedule_action(&mut self, action: PendingAction) {
        self.pending_action = action;
    }

    // ==================== STATE SYNCHRONIZATION HELPERS ====================
    // These methods keep legacy fields in sync with state modules during transition.
    // Call these after modifying state modules to ensure backward compatibility.
    // Once migration is complete, these can be removed.

    /// Sync all state modules to legacy fields
    pub fn sync_to_legacy(&mut self) {
        // View state
        self.selected_index = self.view_state.selected_index;
        self.modules = self.view_state.modules.clone();
        self.stacks = self.view_state.stacks.clone();
        self.deployments = self.view_state.deployments.clone();
        self.current_track = self.view_state.current_track.clone();
        self.available_tracks = self.view_state.available_tracks.clone();
        self.selected_track_index = self.view_state.selected_track_index;
        self.last_track_switch = self.view_state.last_track_switch;

        // Detail state
        self.showing_detail = self.detail_state.showing_detail;
        self.detail_content = self.detail_state.detail_content.clone();
        self.detail_module = self.detail_state.detail_module.clone();
        self.detail_stack = self.detail_state.detail_stack.clone();
        self.detail_deployment = self.detail_state.detail_deployment.clone();
        self.detail_nav_items = self.detail_state.detail_nav_items.clone();
        self.detail_browser_index = self.detail_state.detail_browser_index;
        self.detail_focus_right = self.detail_state.detail_focus_right;
        self.detail_scroll = self.detail_state.detail_scroll;
        self.detail_visible_lines = self.detail_state.detail_visible_lines;
        self.detail_total_lines = self.detail_state.detail_total_lines;
        self.detail_wrap_text = self.detail_state.detail_wrap_text;

        // Search state
        self.search_mode = self.search_state.search_mode;
        self.search_query = self.search_state.search_query.clone();

        // Modal state
        self.showing_versions_modal = self.modal_state.showing_versions_modal;
        self.modal_module_name = self.modal_state.modal_module_name.clone();
        self.modal_track = self.modal_state.modal_track.clone();
        self.modal_track_index = self.modal_state.modal_track_index;
        self.modal_available_tracks = self.modal_state.modal_available_tracks.clone();
        self.modal_versions = self.modal_state.modal_versions.clone();
        self.modal_selected_index = self.modal_state.modal_selected_index;
        self.showing_confirmation = self.modal_state.showing_confirmation;
        self.confirmation_message = self.modal_state.confirmation_message.clone();
        self.confirmation_deployment_index = self.modal_state.confirmation_deployment_index;
        self.confirmation_action = self.modal_state.confirmation_action.clone();

        // Events state
        self.showing_events = self.events_state.showing_events;
        self.events_deployment_id = self.events_state.events_deployment_id.clone();
        self.events_data = self.events_state.events_data.clone();
        self.events_browser_index = self.events_state.events_browser_index;
        self.events_scroll = self.events_state.events_scroll;
        self.events_focus_right = self.events_state.events_focus_right;
        self.events_logs = self.events_state.events_logs.clone();
        self.events_current_job_id = self.events_state.events_current_job_id.clone();
        self.events_log_view = self.events_state.events_log_view.clone();
    }

    /// Sync all legacy fields to state modules
    pub fn sync_from_legacy(&mut self) {
        // View state
        self.view_state.selected_index = self.selected_index;
        self.view_state.modules = self.modules.clone();
        self.view_state.stacks = self.stacks.clone();
        self.view_state.deployments = self.deployments.clone();
        self.view_state.current_track = self.current_track.clone();
        self.view_state.available_tracks = self.available_tracks.clone();
        self.view_state.selected_track_index = self.selected_track_index;
        self.view_state.last_track_switch = self.last_track_switch;

        // Detail state
        self.detail_state.showing_detail = self.showing_detail;
        self.detail_state.detail_content = self.detail_content.clone();
        self.detail_state.detail_module = self.detail_module.clone();
        self.detail_state.detail_stack = self.detail_stack.clone();
        self.detail_state.detail_deployment = self.detail_deployment.clone();
        self.detail_state.detail_nav_items = self.detail_nav_items.clone();
        self.detail_state.detail_browser_index = self.detail_browser_index;
        self.detail_state.detail_focus_right = self.detail_focus_right;
        self.detail_state.detail_scroll = self.detail_scroll;
        self.detail_state.detail_visible_lines = self.detail_visible_lines;
        self.detail_state.detail_total_lines = self.detail_total_lines;
        self.detail_state.detail_wrap_text = self.detail_wrap_text;

        // Search state
        self.search_state.search_mode = self.search_mode;
        self.search_state.search_query = self.search_query.clone();

        // Modal state
        self.modal_state.showing_versions_modal = self.showing_versions_modal;
        self.modal_state.modal_module_name = self.modal_module_name.clone();
        self.modal_state.modal_track = self.modal_track.clone();
        self.modal_state.modal_track_index = self.modal_track_index;
        self.modal_state.modal_available_tracks = self.modal_available_tracks.clone();
        self.modal_state.modal_versions = self.modal_versions.clone();
        self.modal_state.modal_selected_index = self.modal_selected_index;
        self.modal_state.showing_confirmation = self.showing_confirmation;
        self.modal_state.confirmation_message = self.confirmation_message.clone();
        self.modal_state.confirmation_deployment_index = self.confirmation_deployment_index;
        self.modal_state.confirmation_action = self.confirmation_action.clone();

        // Events state
        self.events_state.showing_events = self.showing_events;
        self.events_state.events_deployment_id = self.events_deployment_id.clone();
        self.events_state.events_data = self.events_data.clone();
        self.events_state.events_browser_index = self.events_browser_index;
        self.events_state.events_scroll = self.events_scroll;
        self.events_state.events_focus_right = self.events_focus_right;
        self.events_state.events_logs = self.events_logs.clone();
        self.events_state.events_current_job_id = self.events_current_job_id.clone();
        self.events_state.events_log_view = self.events_log_view.clone();
    }

    pub async fn process_pending_action(&mut self) -> Result<()> {
        let action = self.pending_action.clone();

        self.pending_action = PendingAction::None;

        match action {
            PendingAction::None => {}
            PendingAction::LoadModules => {
                self.load_modules().await?;
            }
            PendingAction::LoadStacks => {
                self.load_stacks().await?;
            }
            PendingAction::LoadDeployments => {
                self.load_deployments().await?;
            }
            PendingAction::ShowModuleDetail(index) => {
                self.selected_index = index;
                self.show_module_detail().await?;
            }
            PendingAction::ShowStackDetail(index) => {
                self.selected_index = index;
                self.show_stack_detail().await?;
            }
            PendingAction::ShowDeploymentDetail(index) => {
                self.selected_index = index;
                self.show_deployment_detail().await?;
            }
            PendingAction::ShowModuleVersions(index) => {
                self.selected_index = index;
                self.show_module_versions().await?;
            }
            PendingAction::ShowStackVersions(index) => {
                self.selected_index = index;
                self.show_stack_versions().await?;
            }
            PendingAction::LoadModalVersions => {
                self.load_modal_versions().await?;
            }
            PendingAction::ShowDeploymentEvents(index) => {
                self.selected_index = index;
                let filtered_deployments = self.get_filtered_deployments();
                if let Some(deployment) = filtered_deployments.get(index) {
                    let deployment_id = deployment.deployment_id.clone();
                    let environment = deployment.environment.clone();
                    let project_id = deployment.project_id.clone();
                    let region = deployment.region.clone();
                    self.show_deployment_events(deployment_id, project_id, region, environment)
                        .await?;
                }
            }
            PendingAction::LoadJobLogs(job_id) => {
                let project_id = self.events_state.project_id.clone();
                let region = self.events_state.region.clone();
                self.load_logs_for_job(&job_id, &project_id, &region)
                    .await?;
            }
            PendingAction::LoadChangeRecord(job_id, environment, deployment_id, change_type) => {
                let project_id = self.events_state.project_id.clone();
                let region = self.events_state.region.clone();
                self.load_change_record(
                    &job_id,
                    &project_id,
                    &region,
                    &environment,
                    &deployment_id,
                    &change_type,
                )
                .await?;
            }
            PendingAction::ReapplyDeployment(index) => {
                self.selected_index = index;
                self.reapply_deployment().await?;
            }
            PendingAction::DestroyDeployment(index) => {
                self.selected_index = index;
                self.destroy_deployment().await?;
            }
            PendingAction::ReloadCurrentDeploymentDetail => {
                // Reload the current deployment detail in the background
                self.reload_deployment_detail_background().await?;
            }
            PendingAction::SaveClaimToFile => {
                self.save_claim_to_file().await?;
            }
            PendingAction::RunClaimFromBuilder => {
                self.run_claim_from_builder().await?;
            }
            PendingAction::OpenStackBuilder => {
                self.open_stack_builder().await?;
            }
            PendingAction::SaveStackToFile => {
                self.save_stack_to_file().await?;
            }
        }

        Ok(())
    }

    pub fn has_pending_action(&self) -> bool {
        self.pending_action != PendingAction::None
    }

    pub fn prepare_pending_action(&mut self) {
        match &self.pending_action {
            PendingAction::None => {}
            PendingAction::LoadModules => {
                self.modules.clear();
                self.set_loading("Loading modules...");
            }
            PendingAction::LoadStacks => {
                self.stacks.clear();
                self.set_loading("Loading stacks...");
            }
            PendingAction::LoadDeployments => {
                self.deployments.clear();
                self.set_loading("Loading deployments...");
            }
            PendingAction::ShowModuleDetail(_) => {
                self.set_loading("Loading module details...");
            }
            PendingAction::ShowStackDetail(_) => {
                self.set_loading("Loading stack details...");
            }
            PendingAction::ShowDeploymentDetail(_) => {
                self.set_loading("Loading deployment details...");
            }
            PendingAction::ShowModuleVersions(_) => {
                self.set_loading("Loading module versions...");
            }
            PendingAction::ShowStackVersions(_) => {
                self.set_loading("Loading stack versions...");
            }
            PendingAction::LoadModalVersions => {
                self.modal_versions.clear();
                self.set_loading("Loading versions...");
            }
            PendingAction::ShowDeploymentEvents(_) => {
                self.set_loading("Loading deployment events...");
            }
            PendingAction::LoadJobLogs(_) => {
                self.set_loading("Loading job logs...");
            }
            PendingAction::LoadChangeRecord(_, _, _, _) => {
                self.set_loading("Loading change record...");
            }
            PendingAction::ReapplyDeployment(_) => {
                self.set_loading("Reapplying deployment...");
            }
            PendingAction::DestroyDeployment(_) => {
                self.set_loading("Destroying deployment...");
            }
            PendingAction::ReloadCurrentDeploymentDetail => {
                self.set_loading("Reloading deployment details...");
            }
            PendingAction::SaveClaimToFile => {
                self.set_loading("Saving claim to file...");
            }
            PendingAction::RunClaimFromBuilder => {
                self.set_loading("Running claim...");
            }
            PendingAction::OpenStackBuilder => {
                self.set_loading("Loading modules...");
            }
            PendingAction::SaveStackToFile => {
                self.set_loading("Saving stack to file...");
            }
        }
    }

    pub fn preload_projects(&self) {
        if let Some(sender) = &self.background_sender {
            let sender_clone = sender.clone();
            tokio::spawn(async move {
                let result = if is_http_mode_enabled() {
                    http_client::http_get_all_projects()
                        .await
                        .and_then(|values| {
                            values
                                .into_iter()
                                .map(|v| serde_json::from_value(v).map_err(Into::into))
                                .collect()
                        })
                } else {
                    current_region_handler()
                        .await
                        .get_all_projects()
                        .await
                        .map_err(|e| anyhow::anyhow!("{}", e))
                };

                let message = match result {
                    Ok(projects) => {
                        crate::tui::background::BackgroundMessage::ProjectsLoaded(Ok(projects))
                    }
                    Err(e) => crate::tui::background::BackgroundMessage::ProjectsLoaded(Err(
                        e.to_string()
                    )),
                };
                let _ = sender_clone.send(message);
            });
        }
    }

    pub async fn load_modules(&mut self) -> Result<()> {
        // Use empty string for "all" track to get modules from all tracks
        let track_filter = if self.current_track == "all" {
            ""
        } else {
            &self.current_track
        };

        let modules = if is_http_mode_enabled() {
            http_client::http_get_all_latest_modules(track_filter).await?
        } else {
            current_region_handler()
                .await
                .get_all_latest_module(track_filter)
                .await?
        };

        let mut module_list: Vec<Module> = modules
            .into_iter()
            .map(|m| Module {
                module: m.module,
                module_name: m.module_name,
                version: m.version,
                track: m.track,
                reference: m.reference,
                timestamp: m.timestamp,
                deprecated: m.deprecated,
                deprecated_message: m.deprecated_message,
            })
            .collect();

        module_list.sort_by(|a, b| a.module_name.cmp(&b.module_name));

        self.modules = module_list;
        self.selected_index = 0;
        self.clear_loading();
        Ok(())
    }

    pub async fn load_stacks(&mut self) -> Result<()> {
        let track_filter = if self.current_track == "all" {
            ""
        } else {
            &self.current_track
        };

        let stacks = if is_http_mode_enabled() {
            http_client::http_get_all_latest_stacks(track_filter).await?
        } else {
            current_region_handler()
                .await
                .get_all_latest_stack(track_filter)
                .await?
        };

        let mut stack_list: Vec<Module> = stacks
            .into_iter()
            .map(|s| Module {
                module: s.module,
                module_name: s.module_name,
                version: s.version,
                track: s.track,
                reference: s.reference,
                timestamp: s.timestamp,
                deprecated: s.deprecated,
                deprecated_message: s.deprecated_message,
            })
            .collect();

        stack_list.sort_by(|a, b| a.module_name.cmp(&b.module_name));

        self.stacks = stack_list;
        self.selected_index = 0;
        self.clear_loading();
        Ok(())
    }

    pub async fn load_deployments(&mut self) -> Result<()> {
        // Populate cache if empty
        if self.projects_cache.is_none() {
            let projects_result = if is_http_mode_enabled() {
                http_client::http_get_all_projects()
                    .await
                    .and_then(|values| {
                        values
                            .into_iter()
                            .map(|v| serde_json::from_value(v).map_err(Into::into))
                            .collect::<Result<Vec<env_defs::ProjectData>>>()
                    })
            } else {
                let handler = current_region_handler().await;
                handler.get_all_projects().await
            };

            match projects_result {
                Ok(projects) => {
                    self.projects_cache = Some(projects);
                }
                Err(_e) => {
                    if !is_http_mode_enabled() {
                        // Fallback to simpler loading if project list fails (non-HTTP only)
                        let handler = current_region_handler().await;
                        let deployments = handler.get_all_deployments("", false).await?;
                        self.process_deployments_internal(deployments);
                    }
                    self.clear_loading();
                    return Ok(());
                }
            }
        }

        // We can safely unwrap here because we just populated it or returned
        let projects = self.projects_cache.as_ref().unwrap();

        // Reset deployments and filters
        self.deployments.clear();
        self.available_projects.clear();
        self.available_regions.clear();

        let mut project_names: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();

        // Count total requests and populate filters
        let mut total_requests = 0;

        for project in projects {
            project_names.insert(project.project_id.clone(), project.name.clone());

            // Populate filter lists
            // Construct the display string exactly as it is in the filter list
            let project_display = format!("{} ({})", project.name, project.project_id);
            self.available_projects.push(project_display.clone());
            for region in &project.regions {
                if !self.available_regions.contains(region) {
                    self.available_regions.push(region.clone());
                }
            }

            // Only count requests that match the current filters
            let project_match = self
                .selected_project_filter
                .as_ref()
                .is_none_or(|selected| selected == &project_display);
            if project_match {
                for region in &project.regions {
                    let region_match = self
                        .selected_region_filter
                        .as_ref()
                        .is_none_or(|r| r == region);
                    if region_match {
                        total_requests += 1;
                    }
                }
            }
        }
        self.available_projects.sort();
        self.available_regions.sort();

        // If no project selection made yet, force modal
        if !self.project_selection_made {
            self.is_loading = false;
            self.modal_state.show_filter_modal(
                crate::tui::state::modal_state::FilterType::Project,
                self.available_projects.clone(),
                self.selected_project_filter.clone(),
            );
            return Ok(());
        }

        // If no regions, define done
        if total_requests == 0 {
            self.clear_loading();
            return Ok(());
        }

        self.pending_deployment_requests = total_requests;

        // Spawn requests
        if let Some(sender) = &self.background_sender {
            for project in projects {
                // Apply project filter
                let project_display = format!("{} ({})", project.name, project.project_id);
                let project_match = self
                    .selected_project_filter
                    .as_ref()
                    .is_none_or(|selected| selected == &project_display);

                if !project_match {
                    continue;
                }

                for region in &project.regions {
                    let region_match = self
                        .selected_region_filter
                        .as_ref()
                        .is_none_or(|r| r == region);
                    if !region_match {
                        continue;
                    }

                    let project_id = project.project_id.clone();
                    let region_name = region.clone();
                    let sender_clone = sender.clone();
                    let use_http = is_http_mode_enabled();

                    tokio::spawn(async move {
                        let result = if use_http {
                            http_client::http_get_deployments(&project_id, &region_name)
                                .await
                                .and_then(|values| {
                                    values
                                        .into_iter()
                                        .map(|v| {
                                            serde_json::from_value::<env_defs::DeploymentResp>(v)
                                                .map_err(Into::into)
                                        })
                                        .collect::<anyhow::Result<Vec<_>>>()
                                })
                        } else {
                            let h = env_common::interface::GenericCloudHandler::workload(
                                &project_id,
                                &region_name,
                            )
                            .await;
                            h.get_all_deployments("", false).await
                        };

                        let message = match result {
                            Ok(deps) => {
                                // Convert to Deployment struct here to save UI thread work?
                                // No, Deployment struct is TUI specific, better keep env_defs::DeploymentResp transmission
                                // But BackgroundMessage needs to be updated or we convert here.
                                // Let's reuse the mapping logic, but we need to do it in app.rs
                                // Actually, let's map it here to avoid sending env_defs structs if possible,
                                // but our existing mapper uses App's logic.
                                // Let's just send the raw deps and map in process_background_message for consistency,
                                // BUT wait, BackgroundMessage::DeploymentsBatchLoaded takes Vec<Deployment> (our TUI struct).
                                // So we MUST map it here.

                                let mapped_deps: Vec<Deployment> = deps
                                    .into_iter()
                                    .map(|d| {
                                        let timestamp = if d.epoch > 0 {
                                            let secs = (d.epoch / 1000) as i64;
                                            chrono::DateTime::from_timestamp(secs, 0)
                                                .map(|dt| {
                                                    dt.format("%Y-%m-%d %H:%M:%S").to_string()
                                                })
                                                .unwrap_or_else(|| "Unknown".to_string())
                                        } else {
                                            "Unknown".to_string()
                                        };

                                        Deployment {
                                            status: d.status.to_string(),
                                            deployment_id: d.deployment_id,
                                            project_id: d.project_id,
                                            region: d.region,
                                            module: d.module,
                                            module_version: d.module_version,
                                            environment: if d.environment.is_empty() {
                                                "default".to_string()
                                            } else {
                                                d.environment
                                            },
                                            epoch: d.epoch,
                                            timestamp,
                                            reference: d.reference,
                                        }
                                    })
                                    .collect();

                                crate::tui::background::BackgroundMessage::DeploymentsBatchLoaded(
                                    Ok(mapped_deps),
                                )
                            }
                            Err(e) => {
                                crate::tui::background::BackgroundMessage::DeploymentsBatchLoaded(
                                    Err(e.to_string()),
                                )
                            }
                        };
                        let _ = sender_clone.send(message);
                    });
                }
            }
        } else {
            // Fallback for no sender (should not happen in main app)
            self.pending_deployment_requests = 0;
            self.clear_loading();
        }

        // We do NOT clear loading here, it will be cleared when pending_deployment_requests hits 0
        Ok(())
    }

    // Helper to process a batch of deployments
    fn process_deployment_batch(&mut self, batch: Vec<Deployment>) {
        // Append
        self.deployments.extend(batch);

        // Sort
        self.deployments
            .sort_by_key(|deployment| std::cmp::Reverse(deployment.epoch));

        // Update filters (need full rebuild or incremental?)
        // Incremental is faster
        // But we need project names map.
        // We can rebuild filters from self.deployments easily.

        let mut available_projects: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut regions: std::collections::HashSet<String> = std::collections::HashSet::new();

        // We need the project names map again. Since we don't store it permanently,
        // we can look it up from projects_cache.
        let mut project_names: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        if let Some(projects) = &self.projects_cache {
            for p in projects {
                project_names.insert(p.project_id.clone(), p.name.clone());
                // Always include all projects in the filter list, not just those with loaded deployments
                available_projects.insert(p.project_id.clone());
                // Always include all regions
                for r in &p.regions {
                    regions.insert(r.clone());
                }
            }
        }

        self.available_projects = available_projects
            .into_iter()
            .map(|id| {
                if let Some(name) = project_names.get(&id) {
                    format!("{} ({})", name, id)
                } else {
                    id
                }
            })
            .collect();
        self.available_projects.sort();

        self.available_regions = regions.into_iter().collect();
        self.available_regions.sort();

        self.selected_index = self
            .selected_index
            .min(self.deployments.len().saturating_sub(1));
    }

    // Helper for non-streaming fallback
    fn process_deployments_internal(&mut self, deployments: Vec<env_defs::DeploymentResp>) {
        let deployments_vec: Vec<Deployment> = deployments
            .into_iter()
            .map(|d| {
                let timestamp = if d.epoch > 0 {
                    let secs = (d.epoch / 1000) as i64;
                    chrono::DateTime::from_timestamp(secs, 0)
                        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
                        .unwrap_or_else(|| "Unknown".to_string())
                } else {
                    "Unknown".to_string()
                };

                Deployment {
                    status: d.status.to_string(),
                    deployment_id: d.deployment_id,
                    project_id: d.project_id,
                    region: d.region,
                    module: d.module,
                    module_version: d.module_version,
                    environment: if d.environment.is_empty() {
                        "default".to_string()
                    } else {
                        d.environment
                    },
                    epoch: d.epoch,
                    timestamp,
                    reference: d.reference,
                }
            })
            .collect();

        self.process_deployment_batch(deployments_vec);
    }

    pub async fn show_module_detail(&mut self) -> Result<()> {
        // Use modal versions if modal is shown, otherwise use filtered modules
        let module = if self.showing_versions_modal {
            self.modal_versions.get(self.modal_selected_index).cloned()
        } else {
            let filtered_modules = self.get_filtered_modules();
            // Get the grouped module and then find the first matching module from the original list
            if let Some(grouped) = filtered_modules.get(self.selected_index) {
                self.modules
                    .iter()
                    .find(|m| m.module_name == grouped.module_name)
                    .cloned()
            } else {
                None
            }
        };

        if let Some(module) = module {
            // Clone the values we need before borrowing self mutably
            let module_name = module.module.clone();
            let module_track = module.track.clone();
            let module_version = module.version.clone();

            match if is_http_mode_enabled() {
                http_client::http_get_module_version(&module_track, &module_name, &module_version)
                    .await
                    .map(Some)
            } else {
                current_region_handler()
                    .await
                    .get_module_version(&module_name, &module_track, &module_version)
                    .await
            }? {
                Some(module_detail) => {
                    use super::utils::build_module_nav_items;
                    let nav_items = build_module_nav_items(&module_detail);
                    let content = serde_json::to_string_pretty(&module_detail)?;

                    // Use detail_state instead of legacy fields
                    self.detail_state.show_module(
                        module_detail.clone(),
                        nav_items.clone(),
                        content.clone(),
                    );

                    // Also update legacy fields for backward compatibility with internal methods
                    self.detail_nav_items = nav_items;
                    self.detail_content = content;
                    self.detail_module = Some(module_detail);
                    self.showing_detail = true;
                    self.detail_scroll = 0;

                    if self.showing_versions_modal {
                        self.close_modal();
                    }
                }
                None => {
                    // Use detail_state instead of legacy fields
                    self.detail_state
                        .show_message("Module not found".to_string());

                    // Also update legacy fields for backward compatibility with internal methods
                    self.detail_content = "Module not found".to_string();
                    self.detail_module = None;
                    self.detail_nav_items = Vec::new();
                    self.showing_detail = true;

                    if self.showing_versions_modal {
                        self.close_modal();
                    }
                }
            }

            self.clear_loading();
        }
        Ok(())
    }

    pub async fn show_stack_detail(&mut self) -> Result<()> {
        let stack = if self.showing_versions_modal {
            self.modal_versions.get(self.modal_selected_index).cloned()
        } else {
            let filtered_stacks = self.get_filtered_stacks();
            // Get the grouped stack and then find the first matching stack from the original list
            if let Some(grouped) = filtered_stacks.get(self.selected_index) {
                self.stacks
                    .iter()
                    .find(|s| s.module_name == grouped.module_name)
                    .cloned()
            } else {
                None
            }
        };

        if let Some(stack) = stack {
            // Clone the values we need before borrowing self mutably
            let stack_name = stack.module.clone();
            let stack_track = stack.track.clone();
            let stack_version = stack.version.clone();

            match if is_http_mode_enabled() {
                http_client::http_get_stack_version(&stack_track, &stack_name, &stack_version)
                    .await
                    .map(Some)
            } else {
                current_region_handler()
                    .await
                    .get_stack_version(&stack_name, &stack_track, &stack_version)
                    .await
            }? {
                Some(stack_detail) => {
                    // Build navigation items for this stack
                    use super::utils::build_stack_nav_items;
                    let nav_items = build_stack_nav_items(&stack_detail);
                    let content = serde_json::to_string_pretty(&stack_detail)?;

                    // Use detail_state instead of legacy fields
                    self.detail_state.show_stack(
                        stack_detail.clone(),
                        nav_items.clone(),
                        content.clone(),
                    );

                    // Also update legacy fields for backward compatibility with internal methods
                    self.detail_nav_items = nav_items;
                    self.detail_content = content;
                    self.detail_stack = Some(stack_detail);
                    self.showing_detail = true;
                    self.detail_scroll = 0;
                    self.detail_browser_index = 0;

                    // Close the modal if it was open
                    if self.showing_versions_modal {
                        self.close_modal();
                    }
                }
                None => {
                    // Use detail_state instead of legacy fields
                    self.detail_state
                        .show_message("Stack not found".to_string());

                    // Also update legacy fields for backward compatibility with internal methods
                    self.detail_content = "Stack not found".to_string();
                    self.detail_stack = None;
                    self.detail_nav_items = Vec::new();
                    self.showing_detail = true;

                    // Close the modal if it was open
                    if self.showing_versions_modal {
                        self.close_modal();
                    }
                }
            }

            self.clear_loading();
        }
        Ok(())
    }

    pub async fn show_deployment_detail(&mut self) -> Result<()> {
        let filtered_deployments = self.get_filtered_deployments();
        if let Some(deployment) = filtered_deployments.get(self.selected_index) {
            // Clone the values we need before borrowing self mutably
            let deployment_id = deployment.deployment_id.clone();
            let environment = deployment.environment.clone();
            let project_id = deployment.project_id.clone();
            let region = deployment.region.clone();

            let deployment_detail = if is_http_mode_enabled() {
                let value = http_client::http_describe_deployment(
                    &project_id,
                    &region,
                    &environment,
                    &deployment_id,
                )
                .await?;
                if value.is_null() {
                    (None, vec![])
                } else {
                    let dep: env_defs::DeploymentResp = serde_json::from_value(value)?;
                    (Some(dep), vec![])
                }
            } else {
                let handler =
                    env_common::interface::GenericCloudHandler::workload(&project_id, &region)
                        .await;
                handler
                    .get_deployment_and_dependents(&deployment_id, &environment, false)
                    .await?
            };

            let (deployment_detail, _) = deployment_detail;

            if let Some(detail) = deployment_detail {
                // Build navigation items for this deployment
                use super::utils::build_deployment_nav_items;
                let nav_items = build_deployment_nav_items(&detail);
                let content = serde_json::to_string_pretty(&detail)?;

                // Use detail_state instead of legacy fields
                self.detail_state.show_deployment(
                    detail.clone(),
                    nav_items.clone(),
                    content.clone(),
                );

                // Also update legacy fields for backward compatibility with internal methods
                self.detail_nav_items = nav_items;
                self.detail_deployment = Some(detail);
                self.detail_content = content;
                self.showing_detail = true;
                self.detail_scroll = 0;
                self.detail_browser_index = 0;
                self.detail_focus_right = false;
            } else {
                let msg = format!(
                    "Deployment not found: {} (proj: {}, reg: {}, env: {})",
                    deployment_id, project_id, region, environment
                );

                // Use detail_state instead of legacy fields
                self.detail_state.show_message(msg.clone());

                // Also update legacy fields for backward compatibility with internal methods
                self.detail_content = msg;
                self.detail_deployment = None;
                self.detail_nav_items = Vec::new();
                self.showing_detail = true;
            }

            self.clear_loading();
        }
        Ok(())
    }

    pub async fn reload_deployment_detail_background(&mut self) -> Result<()> {
        let filtered_deployments = self.get_filtered_deployments();
        if let Some(deployment) = filtered_deployments.get(self.selected_index) {
            // Clone the values we need before borrowing self mutably
            let deployment_id = deployment.deployment_id.clone();
            let environment = deployment.environment.clone();
            let project_id = deployment.project_id.clone();
            let region = deployment.region.clone();

            if let Some(sender) = &self.background_sender {
                let sender_clone = sender.clone();
                let use_http = is_http_mode_enabled();

                // Loading indicator is already set by prepare_pending_action

                // Spawn background task to reload deployment details
                tokio::spawn(async move {
                    let result = if use_http {
                        match http_client::http_describe_deployment(
                            &project_id,
                            &region,
                            &environment,
                            &deployment_id,
                        )
                        .await
                        {
                            Ok(value) => {
                                if value.is_null() {
                                    Ok((None, vec![]))
                                } else {
                                    serde_json::from_value::<env_defs::DeploymentResp>(value)
                                        .map(|dep| (Some(dep), vec![]))
                                        .map_err(|e| anyhow::anyhow!("{}", e))
                                }
                            }
                            Err(e) => Err(e),
                        }
                    } else {
                        let handler = env_common::interface::GenericCloudHandler::workload(
                            &project_id,
                            &region,
                        )
                        .await;
                        handler
                            .get_deployment_and_dependents(&deployment_id, &environment, false)
                            .await
                    };

                    let message = match result {
                        Ok((deployment_detail, _)) => {
                            crate::tui::background::BackgroundMessage::DeploymentDetailLoaded(Ok(
                                deployment_detail,
                            ))
                        }
                        Err(e) => {
                            crate::tui::background::BackgroundMessage::DeploymentDetailLoaded(Err(
                                e.to_string(),
                            ))
                        }
                    };
                    let _ = sender_clone.send(message);
                });
            } else {
                // Fallback to blocking mode if no sender
                self.show_deployment_detail().await?;
            }
        }
        Ok(())
    }

    pub async fn reapply_deployment(&mut self) -> Result<()> {
        use env_common::logic::run_claim;
        use env_defs::ExtraData;

        let filtered_deployments = self.get_filtered_deployments();
        if let Some(deployment) = filtered_deployments.get(self.selected_index) {
            // Clone the values we need
            let deployment_id = deployment.deployment_id.clone();
            let environment = deployment.environment.clone();
            let project_id = deployment.project_id.clone();
            let region = deployment.region.clone();

            let handler =
                env_common::interface::GenericCloudHandler::workload(&project_id, &region).await;

            // Get the deployment details
            let deployment_detail = if is_http_mode_enabled() {
                let value = http_client::http_describe_deployment(
                    &project_id,
                    &region,
                    &environment,
                    &deployment_id,
                )
                .await?;
                if value.is_null() {
                    None
                } else {
                    Some(serde_json::from_value::<env_defs::DeploymentResp>(value)?)
                }
            } else {
                handler
                    .get_deployment(&deployment_id, &environment, false)
                    .await?
            };

            if let Some(detail) = deployment_detail {
                // Get the module details
                let module = if is_http_mode_enabled() && detail.module_type == "stack" {
                    http_client::http_get_stack_version(
                        &detail.module_track,
                        &detail.module,
                        &detail.module_version,
                    )
                    .await
                    .map(Some)
                    .unwrap_or(None)
                } else if is_http_mode_enabled() {
                    http_client::http_get_module_version(
                        &detail.module_track,
                        &detail.module,
                        &detail.module_version,
                    )
                    .await
                    .map(Some)
                    .unwrap_or(None)
                } else if detail.module_type == "stack" {
                    handler
                        .get_stack_version(
                            &detail.module,
                            &detail.module_track,
                            &detail.module_version,
                        )
                        .await?
                } else {
                    handler
                        .get_module_version(
                            &detail.module,
                            &detail.module_track,
                            &detail.module_version,
                        )
                        .await?
                };

                if let Some(module) = module {
                    // Generate the deployment claim using the utility function
                    let claim_yaml = env_utils::generate_deployment_claim(&detail, &module);

                    // Parse the claim YAML
                    let yaml: serde_yaml::Value = serde_yaml::from_str(&claim_yaml)?;

                    let reference_fallback = match hostname::get() {
                        Ok(hostname) => hostname.to_string_lossy().to_string(),
                        Err(e) => {
                            return Err(anyhow::anyhow!("Failed to get hostname: {}", e));
                        }
                    };

                    // Apply the deployment
                    match run_claim(
                        &handler,
                        &yaml,
                        &environment,
                        "apply",
                        vec![],
                        ExtraData::None,
                        &reference_fallback,
                    )
                    .await
                    {
                        Ok((job_id, deployment_id, _)) => {
                            let message = format!(
                                "✅ Deployment reapplied successfully!\n\nJob ID: {}\nDeployment ID: {}\nEnvironment: {}",
                                job_id, deployment_id, environment
                            );

                            // Use detail_state instead of legacy fields
                            self.detail_state.show_message(message.clone());

                            // Also update legacy fields for backward compatibility
                            self.detail_content = message;
                            self.showing_detail = true;
                            self.detail_scroll = 0;

                            // Reload deployments list
                            self.schedule_action(PendingAction::LoadDeployments);
                        }
                        Err(e) => {
                            let message = format!("❌ Failed to reapply deployment:\n\n{}", e);

                            // Use detail_state instead of legacy fields
                            self.detail_state.show_message(message.clone());

                            // Also update legacy fields for backward compatibility
                            self.detail_content = message;
                            self.showing_detail = true;
                            self.detail_scroll = 0;
                        }
                    }
                } else {
                    // Use detail_state instead of legacy fields
                    self.detail_state
                        .show_message("Module not found".to_string());

                    // Also update legacy fields for backward compatibility
                    self.detail_content = "Module not found".to_string();
                    self.showing_detail = true;
                }
            } else {
                // Use detail_state instead of legacy fields
                self.detail_state
                    .show_message("Deployment not found".to_string());

                // Also update legacy fields for backward compatibility
                self.detail_content = "Deployment not found".to_string();
                self.showing_detail = true;
            }

            self.clear_loading();
        }
        Ok(())
    }

    pub async fn destroy_deployment(&mut self) -> Result<()> {
        use env_common::logic::destroy_infra;
        use env_defs::ExtraData;

        let filtered_deployments = self.get_filtered_deployments();
        if let Some(deployment) = filtered_deployments.get(self.selected_index) {
            // Clone the values we need
            let deployment_id = deployment.deployment_id.clone();
            let environment = deployment.environment.clone();
            let project_id = deployment.project_id.clone();
            let region = deployment.region.clone();

            let handler =
                env_common::interface::GenericCloudHandler::workload(&project_id, &region).await;

            // Destroy the deployment
            match destroy_infra(
                &handler,
                &deployment_id,
                &environment,
                ExtraData::None,
                None,   // version
                vec![], // flags
            )
            .await
            {
                Ok(_) => {
                    let message = format!(
                        "✅ Deployment destroy initiated successfully!\n\nDeployment ID: {}\nEnvironment: {}\n\nThe deployment will be destroyed in the background.",
                        deployment_id, environment
                    );

                    // Use detail_state instead of legacy fields
                    self.detail_state.show_message(message.clone());

                    // Also update legacy fields for backward compatibility
                    self.detail_content = message;
                    self.showing_detail = true;
                    self.detail_scroll = 0;

                    // Reload deployments list
                    self.schedule_action(PendingAction::LoadDeployments);
                }
                Err(e) => {
                    let message = format!("❌ Failed to destroy deployment:\n\n{}", e);

                    // Use detail_state instead of legacy fields
                    self.detail_state.show_message(message.clone());

                    // Also update legacy fields for backward compatibility
                    self.detail_content = message;
                    self.showing_detail = true;
                    self.detail_scroll = 0;
                }
            }

            self.clear_loading();
        }
        Ok(())
    }

    pub async fn show_module_versions(&mut self) -> Result<()> {
        let filtered_modules = self.get_filtered_modules();
        if let Some(grouped_module) = filtered_modules.get(self.selected_index) {
            // Clone the module name
            let module_name = grouped_module.module.clone();

            // Determine available tracks and initial selection based on current view
            let (modal_track, available_tracks) = if self.current_track == "all" {
                // When "all" is selected, collect tracks that have versions
                let mut module_tracks = Vec::new();
                if grouped_module.stable_version.is_some() {
                    module_tracks.push("stable".to_string());
                }
                if grouped_module.rc_version.is_some() {
                    module_tracks.push("rc".to_string());
                }
                if grouped_module.beta_version.is_some() {
                    module_tracks.push("beta".to_string());
                }
                if grouped_module.alpha_version.is_some() {
                    module_tracks.push("alpha".to_string());
                }
                if grouped_module.dev_version.is_some() {
                    module_tracks.push("dev".to_string());
                }

                // Select the first available track (prefer stable, rc, beta, alpha, dev order)
                let preferred_order = ["stable", "rc", "beta", "alpha", "dev"];
                let first_track = preferred_order
                    .iter()
                    .find(|&&track| module_tracks.contains(&track.to_string()))
                    .map(|&s| s.to_string())
                    .unwrap_or_else(|| {
                        module_tracks
                            .first()
                            .cloned()
                            .unwrap_or("stable".to_string())
                    });

                (first_track, module_tracks)
            } else {
                // When a specific track is selected, use that track and enable all tracks
                (self.current_track.clone(), vec![])
            };

            // Find the index of the modal track in available_tracks
            let modal_track_index = self
                .available_tracks
                .iter()
                .position(|t| t == &modal_track)
                .unwrap_or(1); // Default to index 1 (stable) if not found

            // Use modal_state instead of legacy fields
            self.modal_state.show_versions_modal(
                module_name,
                modal_track,
                modal_track_index,
                available_tracks,
            );

            // Also update legacy fields for backward compatibility with internal methods
            self.modal_module_name = self.modal_state.modal_module_name.clone();
            self.modal_track = self.modal_state.modal_track.clone();
            self.modal_track_index = self.modal_state.modal_track_index;
            self.modal_available_tracks = self.modal_state.modal_available_tracks.clone();
            self.modal_selected_index = 0;
            self.showing_versions_modal = true;

            // Load versions for this module and track
            self.schedule_action(PendingAction::LoadModalVersions);
            self.clear_loading();
        }
        Ok(())
    }

    pub async fn show_stack_versions(&mut self) -> Result<()> {
        let filtered_stacks = self.get_filtered_stacks();
        if let Some(grouped_stack) = filtered_stacks.get(self.selected_index) {
            // Clone the stack name
            let stack_name = grouped_stack.module.clone();

            // Determine available tracks and initial selection based on current view
            let (modal_track, available_tracks) = if self.current_track == "all" {
                // When "all" is selected, collect tracks that have versions
                let mut stack_tracks = Vec::new();
                if grouped_stack.stable_version.is_some() {
                    stack_tracks.push("stable".to_string());
                }
                if grouped_stack.rc_version.is_some() {
                    stack_tracks.push("rc".to_string());
                }
                if grouped_stack.beta_version.is_some() {
                    stack_tracks.push("beta".to_string());
                }
                if grouped_stack.alpha_version.is_some() {
                    stack_tracks.push("alpha".to_string());
                }
                if grouped_stack.dev_version.is_some() {
                    stack_tracks.push("dev".to_string());
                }

                // Select the first available track (prefer stable, rc, beta, alpha, dev order)
                let preferred_order = ["stable", "rc", "beta", "alpha", "dev"];
                let first_track = preferred_order
                    .iter()
                    .find(|&&track| stack_tracks.contains(&track.to_string()))
                    .map(|&s| s.to_string())
                    .unwrap_or_else(|| {
                        stack_tracks
                            .first()
                            .cloned()
                            .unwrap_or("stable".to_string())
                    });

                (first_track, stack_tracks)
            } else {
                // When a specific track is selected, use that track and enable all tracks
                (self.current_track.clone(), vec![])
            };

            // Find the index of the modal track in available_tracks
            let modal_track_index = self
                .available_tracks
                .iter()
                .position(|t| t == &modal_track)
                .unwrap_or(1); // Default to index 1 (stable) if not found

            // Use modal_state instead of legacy fields
            self.modal_state.show_versions_modal(
                stack_name,
                modal_track,
                modal_track_index,
                available_tracks,
            );

            // Also update legacy fields for backward compatibility with internal methods
            self.modal_module_name = self.modal_state.modal_module_name.clone();
            self.modal_track = self.modal_state.modal_track.clone();
            self.modal_track_index = self.modal_state.modal_track_index;
            self.modal_available_tracks = self.modal_state.modal_available_tracks.clone();
            self.modal_selected_index = 0;
            self.showing_versions_modal = true;

            // Load versions for this stack and track
            self.schedule_action(PendingAction::LoadModalVersions);
            self.clear_loading();
        }
        Ok(())
    }

    pub async fn load_modal_versions(&mut self) -> Result<()> {
        // Load versions based on current view (modules or stacks)
        let versions = if matches!(self.current_view, View::Stacks) {
            if is_http_mode_enabled() {
                http_client::http_get_all_versions_for_stack(
                    &self.modal_track,
                    &self.modal_module_name,
                )
                .await?
            } else {
                current_region_handler()
                    .await
                    .get_all_stack_versions(&self.modal_module_name, &self.modal_track)
                    .await?
            }
        } else {
            if is_http_mode_enabled() {
                http_client::http_get_all_versions_for_module(
                    &self.modal_track,
                    &self.modal_module_name,
                )
                .await?
            } else {
                current_region_handler()
                    .await
                    .get_all_module_versions(&self.modal_module_name, &self.modal_track)
                    .await?
            }
        };

        let mut versions: Vec<Module> = versions
            .into_iter()
            .map(|m| Module {
                module: m.module,
                module_name: m.module_name,
                version: m.version,
                track: m.track,
                reference: m.reference,
                timestamp: m.timestamp,
                deprecated: m.deprecated,
                deprecated_message: m.deprecated_message,
            })
            .collect();

        // Sort by timestamp in descending order (newest first)
        versions.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));

        self.modal_versions = versions;
        self.modal_selected_index = 0;
        self.clear_loading();
        Ok(())
    }

    pub fn move_up(&mut self) {
        if self.selected_index > 0 {
            self.selected_index -= 1;
        }
    }

    pub fn move_down(&mut self) {
        let max_index = if self.search_mode || !self.search_query.is_empty() {
            match self.current_view {
                View::Modules => self.get_filtered_modules().len().saturating_sub(1),
                View::Stacks => self.get_filtered_stacks().len().saturating_sub(1),
                View::Deployments => self.get_filtered_deployments().len().saturating_sub(1),
                _ => 0,
            }
        } else {
            match self.current_view {
                View::Modules => self.modules.len().saturating_sub(1),
                View::Stacks => self.stacks.len().saturating_sub(1),
                View::Deployments => self.deployments.len().saturating_sub(1),
                _ => 0,
            }
        };
        if self.selected_index < max_index {
            self.selected_index += 1;
        }
    }

    pub fn page_up(&mut self) {
        // Move up by 10 items (approximately one page)
        const PAGE_SIZE: usize = 10;
        self.selected_index = self.selected_index.saturating_sub(PAGE_SIZE);
    }

    pub fn page_down(&mut self) {
        // Move down by 10 items (approximately one page)
        const PAGE_SIZE: usize = 10;
        let max_index = match self.current_view {
            View::Modules => self.modules.len().saturating_sub(1),
            View::Stacks => self.stacks.len().saturating_sub(1),
            View::Deployments => self.deployments.len().saturating_sub(1),
            _ => 0,
        };
        self.selected_index = std::cmp::min(self.selected_index + PAGE_SIZE, max_index);
    }

    pub fn scroll_detail_up(&mut self) {
        self.detail_scroll = self.detail_scroll.saturating_sub(1);
    }

    pub fn scroll_detail_down(&mut self) {
        let max_scroll = self.get_max_detail_scroll();
        self.detail_scroll = std::cmp::min(self.detail_scroll.saturating_add(1), max_scroll);
    }

    pub fn scroll_detail_page_up(&mut self) {
        // Scroll up by 10 lines in detail view
        const PAGE_SIZE: u16 = 10;
        self.detail_scroll = self.detail_scroll.saturating_sub(PAGE_SIZE);
    }

    pub fn scroll_detail_page_down(&mut self) {
        // Scroll down by 10 lines in detail view
        const PAGE_SIZE: u16 = 10;
        let max_scroll = self.get_max_detail_scroll();
        self.detail_scroll =
            std::cmp::min(self.detail_scroll.saturating_add(PAGE_SIZE), max_scroll);
    }

    pub fn get_max_detail_scroll(&self) -> u16 {
        // Calculate the maximum scroll position
        // We want to prevent scrolling past the end of the content
        // The max scroll is total lines minus visible lines
        // Add a small buffer to account for line wrapping (20% of total lines)
        if self.detail_total_lines <= self.detail_visible_lines {
            0
        } else {
            let base_max = self
                .detail_total_lines
                .saturating_sub(self.detail_visible_lines);
            // Add 20% buffer for wrapped lines
            let buffer = self.detail_total_lines / 5;
            base_max.saturating_add(buffer)
        }
    }

    pub fn detail_browser_up(&mut self) {
        if self.detail_browser_index > 0 {
            self.detail_browser_index -= 1;
            self.detail_scroll = 0; // Reset scroll when changing item
            self.check_and_load_logs_if_needed();
        }
    }

    pub fn detail_browser_down(&mut self) {
        let max_index = self.detail_nav_items.len().saturating_sub(1);

        if self.detail_browser_index < max_index {
            self.detail_browser_index += 1;
            self.detail_scroll = 0; // Reset scroll when changing item
            self.check_and_load_logs_if_needed();
        }
    }

    /// Check if we're viewing the Logs section of a deployment and trigger loading if needed
    pub fn check_and_load_logs_if_needed(&mut self) {
        if let Some(deployment) = &self.detail_deployment {
            // Calculate the index of the Logs section
            let logs_index = self.calculate_logs_section_index();

            // If we're on the Logs section and haven't loaded logs for this job yet
            if self.detail_browser_index == logs_index {
                let job_id = deployment.job_id.clone();
                // Only schedule if we haven't loaded this job's logs yet
                if self.events_current_job_id != job_id {
                    self.schedule_action(PendingAction::LoadJobLogs(job_id));
                }
            }
        }
    }

    /// Calculate which browser index corresponds to the Logs section
    pub fn calculate_logs_section_index(&self) -> usize {
        if let Some(deployment) = &self.detail_deployment {
            let mut idx = 1; // Start after General

            // Variables section
            if !deployment.variables.is_null() && deployment.variables.is_object() {
                if let Some(obj) = deployment.variables.as_object() {
                    if !obj.is_empty() {
                        idx += 1;
                    }
                }
            }

            // Outputs section
            if !deployment.output.is_null() && deployment.output.is_object() {
                if let Some(obj) = deployment.output.as_object() {
                    if !obj.is_empty() {
                        idx += 1;
                    }
                }
            }

            // Dependencies section
            if !deployment.dependencies.is_empty() {
                idx += 1;
            }

            // Policy Results section
            if !deployment.policy_results.is_empty() {
                idx += 1;
            }

            // Logs section is at this index
            idx
        } else {
            0
        }
    }

    pub fn detail_focus_left(&mut self) {
        self.detail_focus_right = false;
    }

    pub fn detail_focus_right(&mut self) {
        self.detail_focus_right = true;
    }

    pub fn toggle_detail_wrap(&mut self) {
        self.detail_wrap_text = !self.detail_wrap_text;
    }

    pub fn close_detail(&mut self) {
        // Use detail_state instead of legacy fields
        self.detail_state.close();

        // Also update legacy fields for backward compatibility with internal methods
        self.showing_detail = false;
        self.detail_scroll = 0;
        self.detail_browser_index = 0;
        self.detail_focus_right = false;
        self.detail_module = None;
        self.detail_stack = None;
        self.detail_deployment = None;
        self.detail_nav_items.clear();
        self.detail_total_lines = 0;
    }

    pub async fn show_deployment_events(
        &mut self,
        deployment_id: String,
        project_id: String,
        region: String,
        environment: String,
    ) -> Result<()> {
        // Use events_state instead of legacy fields
        self.events_state
            .show_events(deployment_id.clone(), project_id.clone(), region.clone());

        // Also update legacy fields for backward compatibility with internal methods
        self.showing_events = true;
        self.events_deployment_id = deployment_id.clone();
        self.events_browser_index = 0;
        self.events_scroll = 0;

        self.set_loading("Loading deployment events...");

        let events_result = if is_http_mode_enabled() {
            http_client::http_get_events(&project_id, &region, &environment, &deployment_id)
                .await
                .and_then(|values| {
                    values
                        .into_iter()
                        .map(|v| serde_json::from_value(v).map_err(Into::into))
                        .collect::<anyhow::Result<Vec<env_defs::EventData>>>()
                })
        } else {
            let handler =
                env_common::interface::GenericCloudHandler::workload(&project_id, &region).await;
            handler.get_events(&deployment_id, &environment).await
        };

        match events_result {
            Ok(events) => {
                // Sort events by epoch (oldest first for chronological order)
                let mut sorted_events = events;
                sorted_events.sort_by_key(|event| event.epoch);
                self.events_data = sorted_events;
                self.clear_loading();
                Ok(())
            }
            Err(e) => {
                self.events_data.clear();
                self.clear_loading();
                Err(e)
            }
        }
    }

    pub fn close_events(&mut self) {
        // Use events_state instead of legacy fields
        self.events_state.close();

        // Also update legacy fields for backward compatibility with internal methods
        self.showing_events = false;
        self.events_deployment_id.clear();
        self.events_data.clear();
        self.events_browser_index = 0;
        self.events_scroll = 0;
        self.events_focus_right = false;
        self.events_logs.clear();
        self.events_current_job_id.clear();
        self.events_log_view = EventsLogView::Events;
    }

    pub fn events_browser_up(&mut self) {
        if self.events_browser_index > 0 {
            self.events_browser_index -= 1;
            self.events_scroll = 0; // Reset scroll when changing job
            self.events_log_view = EventsLogView::Events; // Switch back to Events view
        }
    }

    pub fn events_browser_down(&mut self) {
        // Group events by job_id to get the count
        let job_count = self.get_grouped_events().len();
        if job_count > 0 && self.events_browser_index < job_count.saturating_sub(1) {
            self.events_browser_index += 1;
            self.events_scroll = 0; // Reset scroll when changing job
            self.events_log_view = EventsLogView::Events; // Switch back to Events view
        }
    }

    pub async fn load_logs_for_job(
        &mut self,
        job_id: &str,
        project_id: &str,
        region: &str,
    ) -> Result<()> {
        self.load_logs_for_job_with_options(job_id, project_id, region, true)
            .await
    }

    pub async fn load_logs_for_job_with_options(
        &mut self,
        job_id: &str,
        project_id: &str,
        region: &str,
        show_loading: bool,
    ) -> Result<()> {
        if let Some(sender) = &self.background_sender {
            let job_id = job_id.to_string();
            let project_id = project_id.to_string();
            let region = region.to_string();
            let sender_clone = sender.clone();

            // Only clear logs and show loading for initial load, not auto-refresh
            if show_loading {
                self.events_logs.clear();
                self.set_loading("Loading logs...");
            }
            self.events_current_job_id = job_id.clone();

            // Spawn background task to load logs
            tokio::spawn(async move {
                let result = if http_client::is_http_mode_enabled() {
                    http_client::http_get_logs(&project_id, &region, &job_id)
                        .await
                        .map(|text| {
                            text.lines()
                                .map(|line| env_defs::LogData {
                                    message: line.to_string(),
                                })
                                .collect::<Vec<_>>()
                        })
                } else {
                    let handler =
                        env_common::interface::GenericCloudHandler::workload(&project_id, &region)
                            .await;
                    handler.read_logs(&job_id).await
                };
                let message = match result {
                    Ok(logs) => {
                        crate::tui::background::BackgroundMessage::JobLogsLoaded(Ok((job_id, logs)))
                    }
                    Err(e) => {
                        crate::tui::background::BackgroundMessage::JobLogsLoaded(Err(e.to_string()))
                    }
                };
                let _ = sender_clone.send(message);
            });

            Ok(())
        } else {
            // Fallback to blocking mode if no sender
            self.events_current_job_id = job_id.to_string();

            if show_loading {
                self.events_logs.clear();
                self.set_loading("Loading logs...");
            }

            let logs_result = if is_http_mode_enabled() {
                http_client::http_get_logs(project_id, region, job_id)
                    .await
                    .map(|text| {
                        text.lines()
                            .map(|line| env_defs::LogData {
                                message: line.to_string(),
                            })
                            .collect::<Vec<_>>()
                    })
            } else {
                let handler =
                    env_common::interface::GenericCloudHandler::workload(project_id, region).await;
                handler.read_logs(job_id).await
            };
            match logs_result {
                Ok(logs) => {
                    self.events_logs = logs;
                    if show_loading {
                        self.clear_loading();
                    }
                    Ok(())
                }
                Err(e) => {
                    if show_loading {
                        self.events_logs.clear();
                        self.clear_loading();
                    }
                    eprintln!("Warning: Failed to load logs for job {}: {}", job_id, e);
                    Ok(())
                }
            }
        }
    }

    pub async fn load_change_record(
        &mut self,
        job_id: &str,
        project_id: &str,
        region: &str,
        environment: &str,
        deployment_id: &str,
        change_type: &str,
    ) -> Result<()> {
        if let Some(sender) = &self.background_sender {
            let job_id = job_id.to_string();
            let environment = environment.to_string();
            let deployment_id = deployment_id.to_string();
            let change_type = change_type.to_string();
            let project_id = project_id.to_string();
            let region = region.to_string();
            let sender_clone = sender.clone();
            let use_http = is_http_mode_enabled();

            self.set_loading("Loading change record...");

            // Spawn background task to load change record
            tokio::spawn(async move {
                let result = if use_http {
                    http_client::http_get_change_record(
                        &project_id,
                        &region,
                        &environment,
                        &deployment_id,
                        &job_id,
                        &change_type,
                    )
                    .await
                    .and_then(|v| serde_json::from_value(v).map_err(Into::into))
                } else {
                    let handler =
                        env_common::interface::GenericCloudHandler::workload(&project_id, &region)
                            .await;
                    handler
                        .get_change_record(&environment, &deployment_id, &job_id, &change_type)
                        .await
                };
                let message = match result {
                    Ok(change_record) => {
                        crate::tui::background::BackgroundMessage::ChangeRecordLoaded(Ok((
                            job_id,
                            change_record,
                        )))
                    }
                    Err(e) => crate::tui::background::BackgroundMessage::ChangeRecordLoaded(Err(
                        e.to_string()
                    )),
                };
                let _ = sender_clone.send(message);
            });

            Ok(())
        } else {
            // Fallback to blocking mode if no sender
            self.set_loading("Loading change record...");

            let change_result = if is_http_mode_enabled() {
                http_client::http_get_change_record(
                    project_id,
                    region,
                    environment,
                    deployment_id,
                    job_id,
                    change_type,
                )
                .await
                .and_then(|v| serde_json::from_value(v).map_err(Into::into))
            } else {
                let handler =
                    env_common::interface::GenericCloudHandler::workload(project_id, region).await;
                handler
                    .get_change_record(environment, deployment_id, job_id, change_type)
                    .await
            };
            match change_result {
                Ok(change_record) => {
                    self.change_records
                        .insert(job_id.to_string(), change_record.clone());
                    self.events_state
                        .change_records
                        .insert(job_id.to_string(), change_record);
                    self.clear_loading();
                    Ok(())
                }
                Err(e) => {
                    self.clear_loading();
                    eprintln!(
                        "Warning: Failed to load change record for job {}: {}",
                        job_id, e
                    );
                    Ok(())
                }
            }
        }
    }

    pub fn get_grouped_events(&self) -> Vec<(String, Vec<&env_defs::EventData>)> {
        use std::collections::HashMap;

        let mut jobs: HashMap<String, Vec<&env_defs::EventData>> = HashMap::new();

        for event in &self.events_data {
            jobs.entry(event.job_id.clone()).or_default().push(event);
        }

        // Convert to sorted vec (by first event epoch in each job, most recent first)
        let mut job_list: Vec<(String, Vec<&env_defs::EventData>)> = jobs.into_iter().collect();
        job_list.sort_by(|a, b| {
            let a_epoch = a.1.first().map(|e| e.epoch).unwrap_or(0);
            let b_epoch = b.1.first().map(|e| e.epoch).unwrap_or(0);
            b_epoch.cmp(&a_epoch) // Reversed to show most recent first
        });

        job_list
    }

    pub fn scroll_events_up(&mut self) {
        self.events_scroll = self.events_scroll.saturating_sub(1);
    }

    pub fn scroll_events_down(&mut self) {
        let max_scroll = self
            .detail_total_lines
            .saturating_sub(self.detail_visible_lines);
        self.events_scroll = std::cmp::min(self.events_scroll.saturating_add(1), max_scroll);
    }

    pub fn scroll_events_page_up(&mut self) {
        const PAGE_SIZE: u16 = 10;
        self.events_scroll = self.events_scroll.saturating_sub(PAGE_SIZE);
    }

    pub fn scroll_events_page_down(&mut self) {
        const PAGE_SIZE: u16 = 10;
        let max_scroll = self
            .detail_total_lines
            .saturating_sub(self.detail_visible_lines);
        self.events_scroll =
            std::cmp::min(self.events_scroll.saturating_add(PAGE_SIZE), max_scroll);
    }

    pub fn events_toggle_focus(&mut self) {
        self.events_focus_right = !self.events_focus_right;
    }

    pub fn events_focus_left(&mut self) {
        self.events_focus_right = false;
    }

    pub fn events_focus_right(&mut self) {
        self.events_focus_right = true;
    }

    pub fn events_log_view_next(&mut self) {
        self.events_log_view = match self.events_log_view {
            EventsLogView::Events => EventsLogView::Logs,
            EventsLogView::Logs => EventsLogView::Changelog,
            EventsLogView::Changelog => EventsLogView::Events,
        };
        self.events_scroll = 0; // Reset scroll when changing view
    }

    pub fn events_log_view_previous(&mut self) {
        self.events_log_view = match self.events_log_view {
            EventsLogView::Events => EventsLogView::Changelog,
            EventsLogView::Logs => EventsLogView::Events,
            EventsLogView::Changelog => EventsLogView::Logs,
        };
        self.events_scroll = 0; // Reset scroll when changing view
    }

    pub fn close_modal(&mut self) {
        // Use modal_state instead of legacy fields
        self.modal_state.close_versions_modal();

        // Also update legacy fields for backward compatibility with internal methods
        self.showing_versions_modal = false;
        self.modal_versions.clear();
        self.modal_module_name.clear();
        self.modal_available_tracks.clear();
        self.modal_selected_index = 0;
    }

    pub fn modal_move_up(&mut self) {
        if self.modal_selected_index > 0 {
            self.modal_selected_index -= 1;
        }
    }

    pub fn modal_move_down(&mut self) {
        let max_index = self.modal_versions.len().saturating_sub(1);
        if self.modal_selected_index < max_index {
            self.modal_selected_index += 1;
        }
    }

    pub fn modal_next_track(&mut self) {
        // Find the next available track
        let mut next_index = self.modal_track_index + 1;
        while next_index < self.available_tracks.len() {
            let track = &self.available_tracks[next_index];
            // Skip "all" and unavailable tracks
            if track != "all" && self.modal_available_tracks.contains(track) {
                self.modal_track_index = next_index;
                self.modal_track = track.clone();
                // Non-blocking: don't automatically reload, user must press 'r' to reload
                return;
            }
            next_index += 1;
        }
        // If we didn't find any, stay where we are
    }

    pub fn modal_previous_track(&mut self) {
        // Find the previous available track
        if self.modal_track_index > 0 {
            let mut prev_index = self.modal_track_index - 1;
            loop {
                let track = &self.available_tracks[prev_index];
                // Skip "all" and unavailable tracks
                if track != "all" && self.modal_available_tracks.contains(track) {
                    self.modal_track_index = prev_index;
                    self.modal_track = track.clone();
                    // Non-blocking: don't automatically reload, user must press 'r' to reload
                    return;
                }
                if prev_index == 0 {
                    break;
                }
                prev_index -= 1;
            }
        }
        // If we didn't find any, stay where we are
    }

    pub fn modal_reload_versions(&mut self) {
        self.schedule_action(PendingAction::LoadModalVersions);
    }

    pub fn next_track(&mut self) {
        if self.selected_track_index < self.available_tracks.len() - 1 {
            self.selected_track_index += 1;
            self.current_track = self.available_tracks[self.selected_track_index].clone();
            // Record the time of track switch for debounced reload
            self.last_track_switch = Some(std::time::Instant::now());
        }
    }

    pub fn previous_track(&mut self) {
        if self.selected_track_index > 0 {
            self.selected_track_index -= 1;
            self.current_track = self.available_tracks[self.selected_track_index].clone();
            // Record the time of track switch for debounced reload
            self.last_track_switch = Some(std::time::Instant::now());
        }
    }

    pub fn check_track_switch_timeout(&mut self) {
        if let Some(switch_time) = self.last_track_switch {
            if switch_time.elapsed() >= std::time::Duration::from_secs(1) {
                // It's been 1 second since the last track switch, trigger reload
                self.last_track_switch = None;
                if matches!(self.current_view, View::Modules) && !self.is_loading {
                    self.schedule_action(PendingAction::LoadModules);
                }
            }
        }
    }

    pub fn change_view(&mut self, view: View) {
        if self.current_view != view {
            // Clear old data when changing views to avoid showing stale data
            match &view {
                View::Modules => {
                    self.modules.clear();
                }
                View::Stacks => {
                    self.stacks.clear();
                }
                View::Deployments => {
                    self.deployments.clear();
                }
                _ => {}
            }
            self.current_view = view;
            self.selected_index = 0;
            self.showing_detail = false;
        }
    }

    pub fn enter_search_mode(&mut self) {
        // Use search_state instead of legacy fields
        self.search_state.enter_search_mode();

        // Also update legacy fields for backward compatibility with internal methods
        self.search_mode = true;
        self.search_query.clear();
        self.selected_index = 0;
    }

    pub fn exit_search_mode(&mut self) {
        // Use search_state instead of legacy fields
        self.search_state.exit_search_mode();

        // Also update legacy fields for backward compatibility with internal methods
        self.search_mode = false;
        self.search_query.clear();
        self.selected_index = 0;
    }

    pub fn search_input(&mut self, c: char) {
        // Use search_state instead of legacy fields
        self.search_state.input(c);

        // Also update legacy fields for backward compatibility with internal methods
        self.search_query.push(c);
        self.selected_index = 0;
    }

    pub fn search_backspace(&mut self) {
        // Use search_state instead of legacy fields
        self.search_state.backspace();

        // Also update legacy fields for backward compatibility with internal methods
        self.search_query.pop();
        self.selected_index = 0;
    }

    pub fn get_filtered_modules(&self) -> Vec<GroupedModule> {
        use std::collections::HashMap;

        // First, apply search filter if needed
        let filtered: Vec<&Module> = if self.search_mode && !self.search_query.is_empty() {
            let query_lower = self.search_query.to_lowercase();
            self.modules
                .iter()
                .filter(|m| {
                    m.module_name.to_lowercase().contains(&query_lower)
                        || m.module.to_lowercase().contains(&query_lower)
                        || m.version.to_lowercase().contains(&query_lower)
                        || m.track.to_lowercase().contains(&query_lower)
                })
                .collect()
        } else {
            self.modules.iter().collect()
        };

        // Group modules by module_name
        let mut grouped_map: HashMap<String, GroupedModule> = HashMap::new();

        for module in filtered {
            grouped_map
                .entry(module.module_name.clone())
                .and_modify(|gm| {
                    // Update the version for the appropriate track
                    match module.track.as_str() {
                        "stable" => {
                            gm.stable_version = Some(module.version.clone());
                            if module.deprecated {
                                gm.stable_deprecated = true;
                            }
                        }
                        "rc" => {
                            gm.rc_version = Some(module.version.clone());
                            if module.deprecated {
                                gm.rc_deprecated = true;
                            }
                        }
                        "beta" => {
                            gm.beta_version = Some(module.version.clone());
                            if module.deprecated {
                                gm.beta_deprecated = true;
                            }
                        }
                        "alpha" => {
                            gm.alpha_version = Some(module.version.clone());
                            if module.deprecated {
                                gm.alpha_deprecated = true;
                            }
                        }
                        "dev" => {
                            gm.dev_version = Some(module.version.clone());
                            if module.deprecated {
                                gm.dev_deprecated = true;
                            }
                        }
                        _ => {}
                    }
                    // Track if any version is deprecated
                    if module.deprecated {
                        gm.has_deprecated = true;
                    }
                })
                .or_insert_with(|| {
                    let mut gm = GroupedModule {
                        module: module.module.clone(),
                        module_name: module.module_name.clone(),
                        stable_version: None,
                        rc_version: None,
                        beta_version: None,
                        alpha_version: None,
                        dev_version: None,
                        has_deprecated: module.deprecated,
                        stable_deprecated: false,
                        rc_deprecated: false,
                        beta_deprecated: false,
                        alpha_deprecated: false,
                        dev_deprecated: false,
                    };
                    // Set the version for the current track
                    match module.track.as_str() {
                        "stable" => {
                            gm.stable_version = Some(module.version.clone());
                            gm.stable_deprecated = module.deprecated;
                        }
                        "rc" => {
                            gm.rc_version = Some(module.version.clone());
                            gm.rc_deprecated = module.deprecated;
                        }
                        "beta" => {
                            gm.beta_version = Some(module.version.clone());
                            gm.beta_deprecated = module.deprecated;
                        }
                        "alpha" => {
                            gm.alpha_version = Some(module.version.clone());
                            gm.alpha_deprecated = module.deprecated;
                        }
                        "dev" => {
                            gm.dev_version = Some(module.version.clone());
                            gm.dev_deprecated = module.deprecated;
                        }
                        _ => {}
                    }
                    gm
                });
        }

        // Convert to vec and sort by module name
        let mut result: Vec<GroupedModule> = grouped_map.into_values().collect();
        result.sort_by(|a, b| a.module_name.cmp(&b.module_name));

        result
    }

    pub fn get_filtered_stacks(&self) -> Vec<GroupedModule> {
        use std::collections::HashMap;

        // First, apply search filter if needed
        let filtered: Vec<&Module> = if self.search_mode && !self.search_query.is_empty() {
            let query_lower = self.search_query.to_lowercase();
            self.stacks
                .iter()
                .filter(|s| {
                    s.module_name.to_lowercase().contains(&query_lower)
                        || s.module.to_lowercase().contains(&query_lower)
                        || s.version.to_lowercase().contains(&query_lower)
                        || s.track.to_lowercase().contains(&query_lower)
                })
                .collect()
        } else {
            self.stacks.iter().collect()
        };

        // Group stacks by module_name
        let mut grouped_map: HashMap<String, GroupedModule> = HashMap::new();

        for stack in filtered {
            grouped_map
                .entry(stack.module_name.clone())
                .and_modify(|gm| {
                    // Update the version for the appropriate track
                    match stack.track.as_str() {
                        "stable" => {
                            gm.stable_version = Some(stack.version.clone());
                            if stack.deprecated {
                                gm.stable_deprecated = true;
                            }
                        }
                        "rc" => {
                            gm.rc_version = Some(stack.version.clone());
                            if stack.deprecated {
                                gm.rc_deprecated = true;
                            }
                        }
                        "beta" => {
                            gm.beta_version = Some(stack.version.clone());
                            if stack.deprecated {
                                gm.beta_deprecated = true;
                            }
                        }
                        "alpha" => {
                            gm.alpha_version = Some(stack.version.clone());
                            if stack.deprecated {
                                gm.alpha_deprecated = true;
                            }
                        }
                        "dev" => {
                            gm.dev_version = Some(stack.version.clone());
                            if stack.deprecated {
                                gm.dev_deprecated = true;
                            }
                        }
                        _ => {}
                    }
                    // Track if any version is deprecated
                    if stack.deprecated {
                        gm.has_deprecated = true;
                    }
                })
                .or_insert_with(|| {
                    let mut gm = GroupedModule {
                        module: stack.module.clone(),
                        module_name: stack.module_name.clone(),
                        stable_version: None,
                        rc_version: None,
                        beta_version: None,
                        alpha_version: None,
                        dev_version: None,
                        has_deprecated: stack.deprecated,
                        stable_deprecated: false,
                        rc_deprecated: false,
                        beta_deprecated: false,
                        alpha_deprecated: false,
                        dev_deprecated: false,
                    };
                    // Set the version for the current track
                    match stack.track.as_str() {
                        "stable" => {
                            gm.stable_version = Some(stack.version.clone());
                            gm.stable_deprecated = stack.deprecated;
                        }
                        "rc" => {
                            gm.rc_version = Some(stack.version.clone());
                            gm.rc_deprecated = stack.deprecated;
                        }
                        "beta" => {
                            gm.beta_version = Some(stack.version.clone());
                            gm.beta_deprecated = stack.deprecated;
                        }
                        "alpha" => {
                            gm.alpha_version = Some(stack.version.clone());
                            gm.alpha_deprecated = stack.deprecated;
                        }
                        "dev" => {
                            gm.dev_version = Some(stack.version.clone());
                            gm.dev_deprecated = stack.deprecated;
                        }
                        _ => {}
                    }
                    gm
                });
        }

        // Convert to vec and sort by module name
        let mut result: Vec<GroupedModule> = grouped_map.into_values().collect();
        result.sort_by(|a, b| a.module_name.cmp(&b.module_name));

        result
    }

    pub fn get_filtered_deployments(&self) -> Vec<&Deployment> {
        let mut filtered: Vec<&Deployment> = self.deployments.iter().collect();

        // Apply project filter
        if let Some(project) = &self.selected_project_filter {
            // Extract project ID if format is "Name (ID)"
            let project_id = if project.contains('(') && project.ends_with(')') {
                project
                    .split('(')
                    .next_back()
                    .unwrap_or(project)
                    .trim_end_matches(')')
            } else {
                project
            };
            filtered.retain(|d| d.project_id == project_id);
        }

        // Apply region filter
        if let Some(region) = &self.selected_region_filter {
            filtered.retain(|d| d.region == *region);
        }

        // Apply search filter (if strictly in search mode with query)
        if self.search_mode && !self.search_query.is_empty() {
            let query_lower = self.search_query.to_lowercase();
            filtered.retain(|d| {
                d.module.to_lowercase().contains(&query_lower)
                    || d.module_version.to_lowercase().contains(&query_lower)
                    || d.environment.to_lowercase().contains(&query_lower)
                    || d.deployment_id.to_lowercase().contains(&query_lower)
            });
        }

        filtered
    }

    pub fn show_confirmation(
        &mut self,
        message: String,
        deployment_index: usize,
        action: PendingAction,
    ) {
        self.showing_confirmation = true;
        self.confirmation_message = message.clone();
        self.confirmation_deployment_index = Some(deployment_index);
        self.confirmation_action = action.clone();

        // Also update modal_state directly
        self.modal_state
            .show_confirmation(message, deployment_index, action);
    }

    pub fn close_confirmation(&mut self) {
        self.showing_confirmation = false;
        self.confirmation_message.clear();
        self.confirmation_deployment_index = None;
        self.confirmation_action = PendingAction::None;

        // Also update modal_state directly
        self.modal_state.close_confirmation();
    }

    pub fn confirm_action(&mut self) {
        // For claim builder actions, we don't need a deployment index
        // For deployment-specific actions (destroy, reapply), we use the index
        let action = self.confirmation_action.clone();
        if action != PendingAction::None {
            self.schedule_action(action);
        }
        self.close_confirmation();
    }

    /// Save the claim builder's generated YAML to a file
    pub async fn save_claim_to_file(&mut self) -> Result<()> {
        use std::fs;
        use std::path::PathBuf;

        // Validate the form first
        if let Err(err) = self.claim_builder_state.validate() {
            self.detail_state
                .show_error(&format!("Validation failed: {}", err));
            self.clear_loading();
            return Ok(());
        }

        // Generate the YAML
        self.claim_builder_state.generate_yaml();

        // Create a filename based on deployment name
        let deployment_name = if self.claim_builder_state.deployment_name.is_empty() {
            "deployment".to_string()
        } else {
            self.claim_builder_state.deployment_name.clone()
        };

        let filename = format!("{}.yaml", deployment_name);
        let mut filepath = PathBuf::from("./");
        filepath.push(&filename);

        // Write to file
        match fs::write(&filepath, &self.claim_builder_state.generated_yaml) {
            Ok(_) => {
                self.detail_state
                    .show_message(format!("Claim saved to: {}", filepath.display()));
                // Close the claim builder after successful save
                self.claim_builder_state.close();
            }
            Err(e) => {
                self.detail_state
                    .show_error(&format!("Failed to save claim: {}", e));
            }
        }

        self.clear_loading();
        Ok(())
    }

    pub async fn run_claim_from_builder(&mut self) -> Result<()> {
        use crate::utils::get_environment;
        use env_common::logic::run_claim;
        use env_defs::ExtraData;

        // Validate the form first
        if let Err(err) = self.claim_builder_state.validate() {
            self.detail_state
                .show_error(&format!("Validation failed: {}", err));
            self.clear_loading();
            return Ok(());
        }

        // Generate the YAML
        self.claim_builder_state.generate_yaml();

        // Parse the claim YAML
        let yaml: serde_yaml::Value =
            match serde_yaml::from_str(&self.claim_builder_state.generated_yaml) {
                Ok(y) => y,
                Err(e) => {
                    self.detail_state
                        .show_error(&format!("Failed to parse YAML: {}", e));
                    self.clear_loading();
                    return Ok(());
                }
            };

        // Use the same environment handling as the CLI
        let environment = get_environment("default");

        let reference_fallback = match hostname::get() {
            Ok(hostname) => hostname.to_string_lossy().to_string(),
            Err(e) => {
                self.detail_state
                    .show_error(&format!("Failed to get hostname: {}", e));
                self.clear_loading();
                return Ok(());
            }
        };

        // Run the claim using current_region_handler (same as reapply_deployment)
        let handler = current_region_handler().await;
        match run_claim(
            &handler,
            &yaml,
            &environment,
            "apply",
            vec![],
            ExtraData::None,
            &reference_fallback,
        )
        .await
        {
            Ok((job_id, deployment_id, _)) => {
                let message = format!(
                    "✅ Deployment claim executed successfully!\n\n\
                    Job ID: {}\n\
                    Deployment ID: {}\n\
                    Environment: {}\n\n\
                    The deployment is being processed in the background.\n\
                    You can monitor its progress in the deployments list.\n\n\
                    Press any key to close.",
                    job_id, deployment_id, environment
                );

                // Close the claim builder BEFORE showing the message
                // so the message is displayed in the main view
                self.claim_builder_state.close();

                // Show success message in detail view
                self.detail_state.show_message(message.clone());

                // Reload deployments list to show the new/updated deployment
                self.schedule_action(PendingAction::LoadDeployments);
            }
            Err(e) => {
                let message = format!(
                    "❌ Failed to execute deployment claim:\n\n{}\n\n\
                    Please check your configuration and try again.",
                    e
                );
                self.detail_state.show_error(&message);
            }
        }

        self.clear_loading();
        Ok(())
    }

    /// Open the stack builder with all available modules
    pub async fn open_stack_builder(&mut self) -> Result<()> {
        // Load all modules (from all tracks)
        let modules = current_region_handler()
            .await
            .get_all_latest_module("")
            .await?;

        self.stack_builder_state.open(modules);
        self.clear_loading();

        Ok(())
    }

    /// Save the stack builder's generated YAML to a file
    pub async fn save_stack_to_file(&mut self) -> Result<()> {
        use std::fs;
        use std::path::PathBuf;

        // Generate the YAML if not already generated
        if self.stack_builder_state.generated_yaml.is_empty() {
            self.stack_builder_state.generate_yaml();
        }

        let mut saved_files = Vec::new();
        let mut errors = Vec::new();

        // Save each file separately
        for (filename, content) in &self.stack_builder_state.generated_files {
            let mut filepath = PathBuf::from("./");
            filepath.push(filename);

            match fs::write(&filepath, content) {
                Ok(_) => {
                    saved_files.push(filepath.display().to_string());
                }
                Err(e) => {
                    errors.push(format!("{}: {}", filename, e));
                }
            }
        }

        // Show results
        if errors.is_empty() {
            let file_list = saved_files.join(", ");
            self.detail_state
                .show_message(format!("✅ Stack saved! Files: {}", file_list));
            // Close the stack builder after successful save
            self.stack_builder_state.close();
        } else {
            let error_msg = errors.join("; ");
            self.detail_state
                .show_error(&format!("Failed to save some files: {}", error_msg));
        }

        self.clear_loading();

        Ok(())
    }
}

// Implement VersionItem trait for Module to work with VersionsModal widget
impl crate::tui::widgets::modal::VersionItem for Module {
    fn get_version(&self) -> &str {
        &self.version
    }

    fn get_timestamp(&self) -> &str {
        &self.timestamp
    }

    fn is_deprecated(&self) -> bool {
        self.deprecated
    }

    fn get_deprecated_message(&self) -> Option<&str> {
        self.deprecated_message.as_deref()
    }
}
