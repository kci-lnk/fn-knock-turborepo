use serde::Serialize;
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayReverseProxyThrottleData {
    enabled: bool,
    requests_per_second: i64,
    burst: i64,
    block_seconds: i64,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayReverseProxyThrottleUpdateData {
    enabled: Option<bool>,
    #[schema(minimum = 1)]
    requests_per_second: Option<i64>,
    #[schema(minimum = 1)]
    burst: Option<i64>,
    #[schema(minimum = 1)]
    block_seconds: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayCrawlerBlockerData {
    enabled: bool,
    #[schema(required = true)]
    updated_at: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayCrawlerBlockerUpdateData {
    enabled: Option<bool>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayPortalData {
    enabled: bool,
    select_page_enabled: bool,
    display_style: String,
    show_app_icon: bool,
    show_wol: bool,
    icon_drag_mode: String,
    version: String,
    navigation_mode: String,
    smart_lan_detection: bool,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayPortalUpdateData {
    enabled: Option<bool>,
    select_page_enabled: Option<bool>,
    display_style: Option<String>,
    show_app_icon: Option<bool>,
    show_wol: Option<bool>,
    icon_drag_mode: Option<String>,
    version: Option<String>,
    navigation_mode: Option<String>,
    smart_lan_detection: Option<bool>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayUnmatchedRouteData {
    behavior: String,
    upstream_error_detail: String,
    disabled_host_behavior: String,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayUnmatchedRouteUpdateData {
    behavior: Option<String>,
    upstream_error_detail: Option<String>,
    disabled_host_behavior: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayProxyProtocolData {
    enabled: bool,
    trusted_sources: Vec<String>,
    managed_frp_enabled: bool,
    effective_enabled: bool,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayProxyProtocolUpdateData {
    enabled: bool,
    trusted_sources: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewaySettingsData {
    auth_cache_ttl_seconds: i64,
    auth_cache_unauthorized_ttl_seconds: i64,
    reverse_proxy_throttle: GatewayReverseProxyThrottleData,
    visibility: GatewayVisibilitySummaryData,
    proxy_headers: GatewayProxyHeadersSummaryData,
    host_response: GatewayHostResponseSummaryData,
    proxy_protocol: GatewayProxyProtocolData,
    crawler_blocker: GatewayCrawlerBlockerData,
    portal: GatewayPortalData,
    unmatched_route: GatewayUnmatchedRouteData,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewaySettingsUpdateData {
    #[schema(minimum = 0)]
    auth_cache_ttl_seconds: Option<i64>,
    #[schema(minimum = 0)]
    auth_cache_unauthorized_ttl_seconds: Option<i64>,
    reverse_proxy_throttle: Option<GatewayReverseProxyThrottleUpdateData>,
    crawler_blocker: Option<GatewayCrawlerBlockerUpdateData>,
    portal: Option<GatewayPortalUpdateData>,
    unmatched_route: Option<GatewayUnmatchedRouteUpdateData>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayVisibilitySelectionData {
    province: String,
    #[schema(required = true)]
    city: Option<String>,
    label: String,
    value: String,
    #[schema(required = true)]
    query_city: Option<String>,
    #[schema(required = true)]
    operator: Option<String>,
    is_province_wide: bool,
    is_municipality: bool,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayVisibilitySelectionInputData {
    province: Option<String>,
    query_city: Option<String>,
    operator: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayVisibilityConfigData {
    enabled: bool,
    selections: Vec<GatewayVisibilitySelectionData>,
    custom_cidrs: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayVisibilityUpdateData {
    enabled: Option<bool>,
    selections: Option<Vec<GatewayVisibilitySelectionInputData>>,
    custom_cidrs: Option<Vec<String>>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayVisibilitySummaryData {
    enabled: bool,
    selection_count: usize,
    custom_cidr_count: usize,
    cidr_count: u64,
    range_count: u64,
    #[schema(required = true)]
    updated_at: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayVisibilityDetailsData {
    config: GatewayVisibilityConfigData,
    summary: GatewayVisibilitySummaryData,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayProxyHeadersConfigData {
    disabled_hosts: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayProxyHeadersUpdateData {
    disabled_hosts: Option<Vec<String>>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayProxyHeadersItemData {
    host: String,
    target: String,
    title: String,
    send_proxy_headers: bool,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayProxyHeadersAvailabilityData {
    available: bool,
    reason: String,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayProxyHeadersSummaryData {
    total_count: usize,
    disabled_count: usize,
    #[schema(required = true)]
    updated_at: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayProxyHeadersDetailsData {
    config: GatewayProxyHeadersConfigData,
    availability: GatewayProxyHeadersAvailabilityData,
    items: Vec<GatewayProxyHeadersItemData>,
    summary: GatewayProxyHeadersSummaryData,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayHostResponseConfigData {
    disabled_hosts: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayHostResponseUpdateData {
    disabled_hosts: Option<Vec<String>>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayHostResponseItemData {
    host: String,
    target: String,
    title: String,
    preserve_host: bool,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayHostResponseAvailabilityData {
    available: bool,
    reason: String,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayHostResponseSummaryData {
    total_count: usize,
    disabled_count: usize,
    #[schema(required = true)]
    updated_at: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayHostResponseDetailsData {
    config: GatewayHostResponseConfigData,
    availability: GatewayHostResponseAvailabilityData,
    items: Vec<GatewayHostResponseItemData>,
    summary: GatewayHostResponseSummaryData,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayHttp3UpdateData {
    enabled: bool,
    #[schema(minimum = 0, maximum = 65535)]
    advertised_port: Option<u32>,
}
#[derive(Serialize, ToSchema)]
pub(super) struct GatewayHttp3Data {
    enabled: bool,
    advertised_port: u32,
    state: String,
    listen_addresses: Vec<String>,
    error: String,
    active_connections: u64,
    handshake_failures: u64,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayP2pUpdateData {
    mode: String,
    urls: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayP2pConnectionData {
    connection_no: u64,
    user: String,
    host: String,
    state: String,
    reason: String,
    direct_bytes_per_second: u64,
    direct_bytes: u64,
    rtt_us: Option<u64>,
    changed_at_ms: i64,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayP2pApplicationData {
    host: String,
    direct_users: u32,
    direct_bytes_per_second: u64,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayP2pActivityData {
    applications: Vec<GatewayP2pApplicationData>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayP2pStatsData {
    applications: Vec<GatewayP2pApplicationData>,
    connections: Vec<GatewayP2pConnectionData>,
    peers: u32,
    direct_bytes: u64,
    takeover_bytes: u64,
    takeovers: u64,
    ready_peers: u32,
    direct_streams: u32,
    takeover_streams: u32,
}

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayP2pData {
    mode: String,
    urls: Vec<String>,
    stats: Option<GatewayP2pStatsData>,
}
