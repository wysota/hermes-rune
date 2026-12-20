//! Origin badges for sessions created by messaging platforms.

//! Mirrors Hermes Desktop's `session-source.ts` + `platform-icon.tsx`: local sources stay
//! unbadged, while messaging channels get a small monochrome brand glyph (or letter
//! monogram) beside the session metadata.

use rune::Icon;

static MESSAGE_ICON: Icon = Icon {
    name: "hermes-source-message",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M4 4h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H9l-5 4v-4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2zm3 4v2h10V8H7zm0 4v2h7v-2H7z"/>"#,
};
static HASH_ICON: Icon = Icon {
    name: "hermes-source-hash",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M9.2 3h2.1l-.9 5h3l.9-5h2.1l-.9 5H20v2h-4.9l-.8 4H19v2h-5l-.9 5h-2.1l.9-5h-3l-.9 5H5.9l.9-5H3v-2h4.2l.8-4H4V8h4.4l.8-5zm1 7-.8 4h3l.8-4h-3z"/>"#,
};
static LINK_ICON: Icon = Icon {
    name: "hermes-source-link",
    view: 24.0,
    body: r#"<path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" d="M10 13a5 5 0 0 0 7.1 0l2-2a5 5 0 0 0-7.1-7.1l-1.1 1.1M14 11a5 5 0 0 0-7.1 0l-2 2a5 5 0 0 0 7.1 7.1l1.1-1.1"/>"#,
};
static GLOBE_ICON: Icon = Icon {
    name: "hermes-source-globe",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="9" fill="none" stroke="currentColor" stroke-width="2"/><path fill="none" stroke="currentColor" stroke-width="2" d="M3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18"/>"#,
};

static PHOTON_ICON: Icon = Icon {
    name: "hermes-source-photon",
    view: 24.0,
    body: r#"<rect x="12.75" y="2.5" width="2.5" height="10" rx="1.25" transform="rotate(15 14 7.5)" fill="currentColor"/><rect x="6.75" y="8" width="2.5" height="10" rx="1.25" transform="rotate(15 8 13)" fill="currentColor"/><rect x="14.75" y="13" width="2.5" height="10" rx="1.25" transform="rotate(15 16 18)" fill="currentColor"/>"#,
};

static TELEGRAM_ICON: Icon = Icon {
    name: "hermes-source-telegram",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M11.944 0A12 12 0 0 0 0 12a12 12 0 0 0 12 12 12 12 0 0 0 12-12A12 12 0 0 0 12 0a12 12 0 0 0-.056 0zm4.962 7.224c.1-.002.321.023.465.14a.506.506 0 0 1 .171.325c.016.093.036.306.02.472-.18 1.898-.962 6.502-1.36 8.627-.168.9-.499 1.201-.82 1.23-.696.065-1.225-.46-1.9-.902-1.056-.693-1.653-1.124-2.678-1.8-1.185-.78-.417-1.21.258-1.91.177-.184 3.247-2.977 3.307-3.23.007-.032.014-.15-.056-.212s-.174-.041-.249-.024c-.106.024-1.793 1.14-5.061 3.345-.48.33-.913.49-1.302.48-.428-.008-1.252-.241-1.865-.44-.752-.245-1.349-.374-1.297-.789.027-.216.325-.437.893-.663 3.498-1.524 5.83-2.529 6.998-3.014 3.332-1.386 4.025-1.627 4.476-1.635z"/>"#,
};
static DISCORD_ICON: Icon = Icon {
    name: "hermes-source-discord",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M20.317 4.3698a19.7913 19.7913 0 00-4.8851-1.5152.0741.0741 0 00-.0785.0371c-.211.3753-.4447.8648-.6083 1.2495-1.8447-.2762-3.68-.2762-5.4868 0-.1636-.3933-.4058-.8742-.6177-1.2495a.077.077 0 00-.0785-.037 19.7363 19.7363 0 00-4.8852 1.515.0699.0699 0 00-.0321.0277C.5334 9.0458-.319 13.5799.0992 18.0578a.0824.0824 0 00.0312.0561c2.0528 1.5076 4.0413 2.4228 5.9929 3.0294a.0777.0777 0 00.0842-.0276c.4616-.6304.8731-1.2952 1.226-1.9942a.076.076 0 00-.0416-.1057c-.6528-.2476-1.2743-.5495-1.8722-.8923a.077.077 0 01-.0076-.1277c.1258-.0943.2517-.1923.3718-.2914a.0743.0743 0 01.0776-.0105c3.9278 1.7933 8.18 1.7933 12.0614 0a.0739.0739 0 01.0785.0095c.1202.099.246.1981.3728.2924a.077.077 0 01-.0066.1276 12.2986 12.2986 0 01-1.873.8914.0766.0766 0 00-.0407.1067c.3604.698.7719 1.3628 1.225 1.9932a.076.076 0 00.0842.0286c1.961-.6067 3.9495-1.5219 6.0023-3.0294a.077.077 0 00.0313-.0552c.5004-5.177-.8382-9.6739-3.5485-13.6604a.061.061 0 00-.0312-.0286zM8.02 15.3312c-1.1825 0-2.1569-1.0857-2.1569-2.419 0-1.3332.9555-2.4189 2.157-2.4189 1.2108 0 2.1757 1.0952 2.1568 2.419 0 1.3332-.9555 2.4189-2.1569 2.4189zm7.9748 0c-1.1825 0-2.1569-1.0857-2.1569-2.419 0-1.3332.9554-2.4189 2.1569-2.4189 1.2108 0 2.1757 1.0952 2.1568 2.419 0 1.3332-.946 2.4189-2.1568 2.4189Z"/>"#,
};
static MATTERMOST_ICON: Icon = Icon {
    name: "hermes-source-mattermost",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M12.081 0C7.048-.034 2.339 3.125.637 8.153c-2.125 6.276 1.24 13.086 7.516 15.21 6.276 2.125 13.086-1.24 15.21-7.516 1.727-5.1-.172-10.552-4.311-13.557l.126 2.547c2.065 2.282 2.88 5.512 1.852 8.549-1.534 4.532-6.594 6.915-11.3 5.321-4.708-1.593-7.28-6.559-5.745-11.092 1.031-3.046 3.655-5.121 6.694-5.67l1.642-1.94A4.87 4.87 0 0 0 12.08 0zm3.528 1.094a.284.284 0 0 0-.123.024l-.004.001a.33.33 0 0 0-.109.071c-.145.142-.657.828-.657.828L13.6 3.4l-1.3 1.585-2.232 2.776s-1.024 1.278-.798 2.851c.226 1.574 1.396 2.34 2.304 2.648.907.307 2.302.408 3.438-.704 1.135-1.112 1.098-2.75 1.098-2.75l-.087-3.56-.07-2.05-.047-1.775s.01-.856-.02-1.057a.33.33 0 0 0-.035-.107l-.006-.012-.007-.011a.277.277 0 0 0-.229-.14z"/>"#,
};
static MATRIX_ICON: Icon = Icon {
    name: "hermes-source-matrix",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M.632.55v22.9H2.28V24H0V0h2.28v.55zm7.043 7.26v1.157h.033c.309-.443.683-.784 1.117-1.024.433-.245.936-.365 1.5-.365.54 0 1.033.107 1.481.314.448.208.785.582 1.02 1.108.254-.374.6-.706 1.034-.992.434-.287.95-.43 1.546-.43.453 0 .872.056 1.26.167.388.11.716.286.993.53.276.245.489.559.646.951.152.392.23.863.23 1.417v5.728h-2.349V11.52c0-.286-.01-.559-.032-.812a1.755 1.755 0 0 0-.18-.66 1.106 1.106 0 0 0-.438-.448c-.194-.11-.457-.166-.785-.166-.332 0-.6.064-.803.189a1.38 1.38 0 0 0-.48.499 1.946 1.946 0 0 0-.231.696 5.56 5.56 0 0 0-.06.785v4.768h-2.35v-4.8c0-.254-.004-.503-.018-.752a2.074 2.074 0 0 0-.143-.688 1.052 1.052 0 0 0-.415-.503c-.194-.125-.476-.19-.854-.19-.111 0-.259.024-.439.074-.18.051-.36.143-.53.282-.171.138-.319.337-.439.595-.12.259-.18.6-.18 1.02v4.966H5.46V7.81zm15.693 15.64V.55H21.72V0H24v24h-2.28v-.55z"/>"#,
};
static SIGNAL_ICON: Icon = Icon {
    name: "hermes-source-signal",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M12 0q-.934 0-1.83.139l.17 1.111a11 11 0 0 1 3.32 0l.172-1.111A12 12 0 0 0 12 0M9.152.34A12 12 0 0 0 5.77 1.742l.584.961a10.8 10.8 0 0 1 3.066-1.27zm5.696 0-.268 1.094a10.8 10.8 0 0 1 3.066 1.27l.584-.962A12 12 0 0 0 14.848.34M12 2.25a9.75 9.75 0 0 0-8.539 14.459c.074.134.1.292.064.441l-1.013 4.338 4.338-1.013a.62.62 0 0 1 .441.064A9.7 9.7 0 0 0 12 21.75c5.385 0 9.75-4.365 9.75-9.75S17.385 2.25 12 2.25m-7.092.068a12 12 0 0 0-2.59 2.59l.909.664a11 11 0 0 1 2.345-2.345zm14.184 0-.664.909a11 11 0 0 1 2.345 2.345l.909-.664a12 12 0 0 0-2.59-2.59M1.742 5.77A12 12 0 0 0 .34 9.152l1.094.268a10.8 10.8 0 0 1 1.269-3.066zm20.516 0-.961.584a10.8 10.8 0 0 1 1.27 3.066l1.093-.268a12 12 0 0 0-1.402-3.383M.138 10.168A12 12 0 0 0 0 12q0 .934.139 1.83l1.111-.17A11 11 0 0 1 1.125 12q0-.848.125-1.66zm23.723.002-1.111.17q.125.812.125 1.66c0 .848-.042 1.12-.125 1.66l1.111.172a12.1 12.1 0 0 0 0-3.662M1.434 14.58l-1.094.268a12 12 0 0 0 .96 2.591l-.265 1.14 1.096.255.36-1.539-.188-.365a10.8 10.8 0 0 1-.87-2.35m21.133 0a10.8 10.8 0 0 1-1.27 3.067l.962.584a12 12 0 0 0 1.402-3.383zm-1.793 3.848a11 11 0 0 1-2.345 2.345l.664.909a12 12 0 0 0 2.59-2.59zm-19.959 1.1L.357 21.48a1.8 1.8 0 0 0 2.162 2.161l1.954-.455-.256-1.095-1.953.455a.675.675 0 0 1-.81-.81l.454-1.954zm16.832 1.769a10.8 10.8 0 0 1-3.066 1.27l.268 1.093a12 12 0 0 0 3.382-1.402zm-10.94.213-1.54.36.256 1.095 1.139-.266c.814.415 1.683.74 2.591.961l.268-1.094a10.8 10.8 0 0 1-2.35-.869zm3.634 1.24-.172 1.111a12.1 12.1 0 0 0 3.662 0l-.17-1.111q-.812.125-1.66.125a11 11 0 0 1-1.66-.125"/>"#,
};
static WHATSAPP_ICON: Icon = Icon {
    name: "hermes-source-whatsapp",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M17.472 14.382c-.297-.149-1.758-.867-2.03-.967-.273-.099-.471-.148-.67.15-.197.297-.767.966-.94 1.164-.173.199-.347.223-.644.075-.297-.15-1.255-.463-2.39-1.475-.883-.788-1.48-1.761-1.653-2.059-.173-.297-.018-.458.13-.606.134-.133.298-.347.446-.52.149-.174.198-.298.298-.497.099-.198.05-.371-.025-.52-.075-.149-.669-1.612-.916-2.207-.242-.579-.487-.5-.669-.51-.173-.008-.371-.01-.57-.01-.198 0-.52.074-.792.372-.272.297-1.04 1.016-1.04 2.479 0 1.462 1.065 2.875 1.213 3.074.149.198 2.096 3.2 5.077 4.487.709.306 1.262.489 1.694.625.712.227 1.36.195 1.871.118.571-.085 1.758-.719 2.006-1.413.248-.694.248-1.289.173-1.413-.074-.124-.272-.198-.57-.347m-5.421 7.403h-.004a9.87 9.87 0 01-5.031-1.378l-.361-.214-3.741.982.998-3.648-.235-.374a9.86 9.86 0 01-1.51-5.26c.001-5.45 4.436-9.884 9.888-9.884 2.64 0 5.122 1.03 6.988 2.898a9.825 9.825 0 012.893 6.994c-.003 5.45-4.437 9.884-9.885 9.884m8.413-18.297A11.815 11.815 0 0012.05 0C5.495 0 .16 5.335.157 11.892c0 2.096.547 4.142 1.588 5.945L.057 24l6.305-1.654a11.882 11.882 0 005.683 1.448h.005c6.554 0 11.89-5.335 11.893-11.893a11.821 11.821 0 00-3.48-8.413Z"/>"#,
};
static APPLE_ICON: Icon = Icon {
    name: "hermes-source-apple",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M12.152 6.896c-.948 0-2.415-1.078-3.96-1.04-2.04.027-3.91 1.183-4.961 3.014-2.117 3.675-.546 9.103 1.519 12.09 1.013 1.454 2.208 3.09 3.792 3.039 1.52-.065 2.09-.987 3.935-.987 1.831 0 2.35.987 3.96.948 1.637-.026 2.676-1.48 3.676-2.948 1.156-1.688 1.636-3.325 1.662-3.415-.039-.013-3.182-1.221-3.22-4.857-.026-3.04 2.48-4.494 2.597-4.559-1.429-2.09-3.623-2.324-4.39-2.376-2-.156-3.675 1.09-4.61 1.09zM15.53 3.83c.843-1.012 1.4-2.427 1.245-3.83-1.207.052-2.662.805-3.532 1.818-.78.896-1.454 2.338-1.273 3.714 1.338.104 2.715-.688 3.559-1.701"/>"#,
};
static HOMEASSISTANT_ICON: Icon = Icon {
    name: "hermes-source-homeassistant",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M22.939 10.627 13.061.749a1.505 1.505 0 0 0-2.121 0l-9.879 9.878C.478 11.21 0 12.363 0 13.187v9c0 .826.675 1.5 1.5 1.5h9.227l-4.063-4.062a2.034 2.034 0 0 1-.664.113c-1.13 0-2.05-.92-2.05-2.05s.92-2.05 2.05-2.05 2.05.92 2.05 2.05c0 .233-.041.456-.113.665l3.163 3.163V9.928a2.05 2.05 0 0 1-1.15-1.84c0-1.13.92-2.05 2.05-2.05s2.05.92 2.05 2.05a2.05 2.05 0 0 1-1.15 1.84v8.127l3.146-3.146A2.051 2.051 0 0 1 18 12.239c1.13 0 2.05.92 2.05 2.05s-.92 2.05-2.05 2.05c-.25 0-.488-.047-.709-.13L12.9 20.602v3.088h9.6c.825 0 1.5-.675 1.5-1.5v-9c0-.825-.477-1.977-1.061-2.561z"/>"#,
};
static GMAIL_ICON: Icon = Icon {
    name: "hermes-source-gmail",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M24 5.457v13.909c0 .904-.732 1.636-1.636 1.636h-3.819V11.73L12 16.64l-6.545-4.91v9.273H1.636A1.636 1.636 0 0 1 0 19.366V5.457c0-2.023 2.309-3.178 3.927-1.964L5.455 4.64 12 9.548l6.545-4.91 1.528-1.145C21.69 2.28 24 3.434 24 5.457z"/>"#,
};
static GOOGLECHAT_ICON: Icon = Icon {
    name: "hermes-source-googlechat",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M1.637 0C.733 0 0 .733 0 1.637v16.5c0 .904.733 1.636 1.637 1.636h3.955v3.323c0 .804.97 1.207 1.539.638l3.963-3.96h11.27c.903 0 1.636-.733 1.636-1.637V5.592L18.408 0Zm3.955 5.592h12.816v8.59H8.455l-2.863 2.863Z"/>"#,
};
static WECHAT_ICON: Icon = Icon {
    name: "hermes-source-wechat",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M8.691 2.188C3.891 2.188 0 5.476 0 9.53c0 2.212 1.17 4.203 3.002 5.55a.59.59 0 0 1 .213.665l-.39 1.48c-.019.07-.048.141-.048.213 0 .163.13.295.29.295a.326.326 0 0 0 .167-.054l1.903-1.114a.864.864 0 0 1 .717-.098 10.16 10.16 0 0 0 2.837.403c.276 0 .543-.027.811-.05-.857-2.578.157-4.972 1.932-6.446 1.703-1.415 3.882-1.98 5.853-1.838-.576-3.583-4.196-6.348-8.596-6.348zM5.785 5.991c.642 0 1.162.529 1.162 1.18a1.17 1.17 0 0 1-1.162 1.178A1.17 1.17 0 0 1 4.623 7.17c0-.651.52-1.18 1.162-1.18zm5.813 0c.642 0 1.162.529 1.162 1.18a1.17 1.17 0 0 1-1.162 1.178 1.17 1.17 0 0 1-1.162-1.178c0-.651.52-1.18 1.162-1.18zm5.34 2.867c-1.797-.052-3.746.512-5.28 1.786-1.72 1.428-2.687 3.72-1.78 6.22.942 2.453 3.666 4.229 6.884 4.229.826 0 1.622-.12 2.361-.336a.722.722 0 0 1 .598.082l1.584.926a.272.272 0 0 0 .14.047c.134 0 .24-.111.24-.247 0-.06-.023-.12-.038-.177l-.327-1.233a.582.582 0 0 1-.023-.156.49.49 0 0 1 .201-.398C23.024 18.48 24 16.82 24 14.98c0-3.21-2.931-5.837-6.656-6.088V8.89c-.135-.01-.27-.027-.407-.03zm-2.53 3.274c.535 0 .969.44.969.982a.976.976 0 0 1-.969.983.976.976 0 0 1-.969-.983c0-.542.434-.982.97-.982zm4.844 0c.535 0 .969.44.969.982a.976.976 0 0 1-.969.983.976.976 0 0 1-.969-.983c0-.542.434-.982.969-.982z"/>"#,
};
static QQ_ICON: Icon = Icon {
    name: "hermes-source-qq",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M21.395 15.035a40 40 0 0 0-.803-2.264l-1.079-2.695c.001-.032.014-.562.014-.836C19.526 4.632 17.351 0 12 0S4.474 4.632 4.474 9.241c0 .274.013.804.014.836l-1.08 2.695a39 39 0 0 0-.802 2.264c-1.021 3.283-.69 4.643-.438 4.673.54.065 2.103-2.472 2.103-2.472 0 1.469.756 3.387 2.394 4.771-.612.188-1.363.479-1.845.835-.434.32-.379.646-.301.778.343.578 5.883.369 7.482.189 1.6.18 7.14.389 7.483-.189.078-.132.132-.458-.301-.778-.483-.356-1.233-.646-1.846-.836 1.637-1.384 2.393-3.302 2.393-4.771 0 0 1.563 2.537 2.103 2.472.251-.03.581-1.39-.438-4.673"/>"#,
};
static BILIBILI_ICON: Icon = Icon {
    name: "hermes-source-bilibili",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M17.813 4.653h.854c1.51.054 2.769.578 3.773 1.574 1.004.995 1.524 2.249 1.56 3.76v7.36c-.036 1.51-.556 2.769-1.56 3.773s-2.262 1.524-3.773 1.56H5.333c-1.51-.036-2.769-.556-3.773-1.56S.036 18.858 0 17.347v-7.36c.036-1.511.556-2.765 1.56-3.76 1.004-.996 2.262-1.52 3.773-1.574h.774l-1.174-1.12a1.234 1.234 0 0 1-.373-.906c0-.356.124-.658.373-.907l.027-.027c.267-.249.573-.373.92-.373.347 0 .653.124.92.373L9.653 4.44c.071.071.134.142.187.213h4.267a.836.836 0 0 1 .16-.213l2.853-2.747c.267-.249.573-.373.92-.373.347 0 .662.151.929.4.267.249.391.551.391.907 0 .355-.124.657-.373.906zM5.333 7.24c-.746.018-1.373.276-1.88.773-.506.498-.769 1.13-.786 1.894v7.52c.017.764.28 1.395.786 1.893.507.498 1.134.756 1.88.773h13.334c.746-.017 1.373-.275 1.88-.773.506-.498.769-1.129.786-1.893v-7.52c-.017-.765-.28-1.396-.786-1.894-.507-.497-1.134-.755-1.88-.773zM8 11.107c.373 0 .684.124.933.373.25.249.383.569.4.96v1.173c-.017.391-.15.711-.4.96-.249.25-.56.374-.933.374s-.684-.125-.933-.374c-.25-.249-.383-.569-.4-.96V12.44c0-.373.129-.689.386-.947.258-.257.574-.386.947-.386zm8 0c.373 0 .684.124.933.373.25.249.383.569.4.96v1.173c-.017.391-.15.711-.4.96-.249.25-.56.374-.933.374s-.684-.125-.933-.374c-.25-.249-.383-.569-.4-.96V12.44c.017-.391.15-.711.4-.96.249-.249.56-.373.933-.373Z"/>"#,
};

#[derive(Clone, Copy, Debug)]
pub enum SourceGlyph {
    Icon(&'static Icon),
    Monogram(&'static str),
}

impl PartialEq for SourceGlyph {
    fn eq(&self, other: &Self) -> bool {
        match (*self, *other) {
            (Self::Icon(a), Self::Icon(b)) => std::ptr::eq(a, b),
            (Self::Monogram(a), Self::Monogram(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for SourceGlyph {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceBadge {
    pub label: &'static str,
    pub glyph: SourceGlyph,
}

/// Normalize a session source id the way Hermes Desktop does (trim + lowercase).
pub fn normalize_source(source: &str) -> String {
    source.trim().to_ascii_lowercase()
}

/// Human-readable source label, e.g. `api_server` -> `API`, `qqbot` -> `QQ`.
pub fn source_label(source: &str) -> Option<String> {
    let id = normalize_source(source);
    if id.is_empty() {
        return None;
    }
    let known = match id.as_str() {
        "acp" => Some("ACP"),
        "api_server" => Some("API"),
        "bluebubbles" => Some("iMessage"),
        "buzz" => Some("Buzz"),
        "cli" => Some("CLI"),
        "codex" => Some("Codex"),
        "desktop" => Some("Desktop"),
        "dingtalk" => Some("DingTalk"),
        "discord" => Some("Discord"),
        "email" => Some("Email"),
        "feishu" => Some("Feishu"),
        "gateway" => Some("Gateway"),
        "google_chat" => Some("Google Chat"),
        "googlechat" => Some("Google Chat"),
        "homeassistant" => Some("Home Assistant"),
        "irc" => Some("IRC"),
        "kanban" => Some("Kanban"),
        "line" => Some("LINE"),
        "local" => Some("Local"),
        "matrix" => Some("Matrix"),
        "mattermost" => Some("Mattermost"),
        "ntfy" => Some("ntfy"),
        "oneshot" => Some("One-shot"),
        "photon" => Some("Photon"),
        "qqbot" => Some("QQ"),
        "raft" => Some("Raft"),
        "signal" => Some("Signal"),
        "simplex" => Some("SimpleX Chat"),
        "slack" => Some("Slack"),
        "sms" => Some("SMS"),
        "teams" => Some("Microsoft Teams"),
        "telegram" => Some("Telegram"),
        "tui" => Some("TUI"),
        "webhook" => Some("Webhook"),
        "wecom" => Some("WeCom"),
        "weixin" => Some("WeChat"),
        "whatsapp" => Some("WhatsApp"),
        "whatsapp_cloud" => Some("WhatsApp"),
        "yuanbao" => Some("Yuanbao"),
        _ => None,
    };
    if let Some(label) = known {
        return Some(label.to_owned());
    }
    let mut label = String::new();
    for word in id.split(['_', '-']).filter(|w| !w.is_empty()) {
        if !label.is_empty() {
            label.push(' ');
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            label.extend(first.to_uppercase());
            label.extend(chars);
        }
    }
    (!label.is_empty()).then_some(label)
}

/// Badge for an external messaging source; local/internal sources return `None`.
pub fn messaging_badge(source: &str) -> Option<SourceBadge> {
    let id = normalize_source(source);
    let (label, glyph) = match id.as_str() {
        "telegram" => ("Telegram", SourceGlyph::Icon(&TELEGRAM_ICON)),
        "discord" => ("Discord", SourceGlyph::Icon(&DISCORD_ICON)),
        "slack" => ("Slack", SourceGlyph::Monogram("S")),
        "teams" => ("Microsoft Teams", SourceGlyph::Monogram("T")),
        "mattermost" => ("Mattermost", SourceGlyph::Icon(&MATTERMOST_ICON)),
        "matrix" => ("Matrix", SourceGlyph::Icon(&MATRIX_ICON)),
        "signal" => ("Signal", SourceGlyph::Icon(&SIGNAL_ICON)),
        "whatsapp" => ("WhatsApp", SourceGlyph::Icon(&WHATSAPP_ICON)),
        "whatsapp_cloud" => ("WhatsApp", SourceGlyph::Icon(&WHATSAPP_ICON)),
        "bluebubbles" => ("iMessage", SourceGlyph::Icon(&APPLE_ICON)),
        "photon" => ("Photon", SourceGlyph::Icon(&PHOTON_ICON)),
        "homeassistant" => ("Home Assistant", SourceGlyph::Icon(&HOMEASSISTANT_ICON)),
        "email" => ("Email", SourceGlyph::Icon(&GMAIL_ICON)),
        "sms" => ("SMS", SourceGlyph::Icon(&MESSAGE_ICON)),
        "irc" => ("IRC", SourceGlyph::Icon(&HASH_ICON)),
        "line" => ("LINE", SourceGlyph::Monogram("L")),
        "simplex" => ("SimpleX Chat", SourceGlyph::Monogram("S")),
        "buzz" => ("Buzz", SourceGlyph::Monogram("B")),
        "ntfy" => ("ntfy", SourceGlyph::Icon(&MESSAGE_ICON)),
        "webhook" => ("Webhook", SourceGlyph::Icon(&LINK_ICON)),
        "api_server" => ("API", SourceGlyph::Icon(&GLOBE_ICON)),
        "googlechat" => ("Google Chat", SourceGlyph::Icon(&GOOGLECHAT_ICON)),
        "google_chat" => ("Google Chat", SourceGlyph::Icon(&GOOGLECHAT_ICON)),
        "weixin" => ("WeChat", SourceGlyph::Icon(&WECHAT_ICON)),
        "wecom" => ("WeCom", SourceGlyph::Monogram("W")),
        "qqbot" => ("QQ", SourceGlyph::Icon(&QQ_ICON)),
        "yuanbao" => ("Yuanbao", SourceGlyph::Icon(&BILIBILI_ICON)),
        "dingtalk" => ("DingTalk", SourceGlyph::Monogram("D")),
        "feishu" => ("Feishu", SourceGlyph::Monogram("F")),
        "raft" => ("Raft", SourceGlyph::Icon(&MESSAGE_ICON)),
        _ => return None,
    };
    Some(SourceBadge { label, glyph })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messaging_sources_get_brand_badges_and_local_sources_do_not() {
        assert_eq!(
            messaging_badge(" discord "),
            Some(SourceBadge {
                label: "Discord",
                glyph: SourceGlyph::Icon(&DISCORD_ICON),
            })
        );
        assert_eq!(
            messaging_badge("telegram"),
            Some(SourceBadge {
                label: "Telegram",
                glyph: SourceGlyph::Icon(&TELEGRAM_ICON),
            })
        );
        assert_eq!(
            messaging_badge("google_chat"),
            Some(SourceBadge {
                label: "Google Chat",
                glyph: SourceGlyph::Icon(&GOOGLECHAT_ICON),
            })
        );
        assert_eq!(
            messaging_badge("slack"),
            Some(SourceBadge {
                label: "Slack",
                glyph: SourceGlyph::Monogram("S"),
            })
        );
        for local in ["desktop", "cli", "cron", "web", "subagent", ""] {
            assert!(
                messaging_badge(local).is_none(),
                "{local} should not be badged"
            );
        }
    }

    #[test]
    fn source_labels_match_desktop_names_and_fall_back_to_title_case() {
        assert_eq!(source_label("api_server").as_deref(), Some("API"));
        assert_eq!(source_label("whatsapp_cloud").as_deref(), Some("WhatsApp"));
        assert_eq!(
            source_label("my_custom-channel").as_deref(),
            Some("My Custom Channel")
        );
        assert_eq!(source_label("   "), None);
    }
}
