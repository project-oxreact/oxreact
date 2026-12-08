// SPDX-License-Identifier: MIT
// Sorts window names into the areas of docs/architecture.md §11, plus one
// for the device and platform APIs it does not cover. This only decides where a name is listed on the page;
// whether it is defined comes from oxreact-dom itself.

/** The first area whose patterns match a name gets it. */
export const AREAS = [
  {
    name: "Window and navigation",
    patterns: [
      /^(Location|History|Navigation(?!PreloadManager)\w*|NavigateEvent|PopStateEvent|HashChangeEvent|PageTransitionEvent)$/,
      /^(PageRevealEvent|PageSwapEvent|BeforeUnloadEvent|NotRestoredReason\w*|CloseWatcher|BarProp|External)$/,
      /^(location|history|navigation|external|locationbar|menubar|personalbar|scrollbars|statusbar|toolbar)$/,
      /^(open|close|stop|print|alert|confirm|prompt|find|postMessage|blur|focus|captureEvents|releaseEvents)$/,
      /^(moveBy|moveTo|resizeBy|resizeTo|requestResize|console|Origin)$/,
    ],
  },
  {
    name: "Forms, editing",
    patterns: [
      /^HTML(Input|TextArea|Select|SelectedContent|Option|OptGroup|Button|Form|Label|FieldSet|Legend|Output|DataList|Meter|Progress)Element$/,
      /^(HTMLFormControlsCollection|HTMLOptionsCollection|RadioNodeList|ValidityState|Option)$/,
      /^(FormData|FormDataEvent|SubmitEvent|Selection|getSelection|EditContext|TextFormat\w*|TextUpdateEvent|CharacterBoundsUpdateEvent)$/,
    ],
  },
  {
    name: "CSSOM",
    patterns: [
      /^CSS/,
      /^(StyleSheet|StyleSheetList|MediaList|MediaQueryList|MediaQueryListEvent|StylePropertyMap\w*|WebKitCSSMatrix)$/,
      /^(FontFace\w*|getComputedStyle|matchMedia|styleMedia|Highlight|HighlightRegistry)$/,
    ],
  },
  {
    name: "Geometry",
    patterns: [
      /^DOM(Rect|RectReadOnly|RectList|Point|PointReadOnly|Quad|Matrix|MatrixReadOnly)$/,
      /^(ResizeObserver\w*|IntersectionObserver\w*|VisualViewport|visualViewport|CaretPosition)$/,
      /^(scroll|scrollBy|scrollTo|Screen|screen|ScreenOrientation)$/,
    ],
  },
  {
    name: "Timing",
    patterns: [
      /^(setTimeout|setInterval|clearTimeout|clearInterval|queueMicrotask|structuredClone)$/,
      /^(requestAnimationFrame|cancelAnimationFrame|webkitRequestAnimationFrame|webkitCancelAnimationFrame)$/,
      /^(requestIdleCallback|cancelIdleCallback|IdleDeadline)$/,
      /^(MessageChannel|MessagePort|MessageEvent|BroadcastChannel|Worker|SharedWorker|Worklet)$/,
      /^(performance|Performance\w*|LayoutShift\w*|LargestContentfulPaint|InteractionContentfulPaint|EventCounts)$/,
      /^(TaskAttributionTiming|VisibilityStateEntry|Profiler)$/,
      /^(Animation(?!Event$)\w*|KeyframeEffect|DocumentTimeline|ScrollTimeline|ViewTimeline|ViewTransition\w*|TimelineTrigger\w*)$/,
      /^(scheduler|Scheduler|Scheduling|TaskController|TaskSignal|TaskPriorityChangeEvent|Observable|Subscriber|when)$/,
    ],
  },
  {
    name: "Network, storage",
    patterns: [
      /^(fetch|fetchLater|FetchLaterResult|Request|Response|Headers|XMLHttpRequest\w*|WebSocket\w*|CloseEvent|EventSource)$/,
      /^(URL|URLSearchParams|URLPattern|webkitURL|TextEncoder\w*|TextDecoder\w*|atob|btoa)$/,
      /^(Blob|File|FileReader|FileList|Readable\w*|Writable\w*|TransformStream\w*|\w+QueuingStrategy)$/,
      /^(CompressionStream|DecompressionStream)$/,
      /^(Storage|StorageEvent|localStorage|sessionStorage|IDB\w*|indexedDB|StorageManager|StorageBucket\w*|QuotaExceededError)$/,
      /^(Crypto|CryptoKey|SubtleCrypto|crypto)$/,
      /^(Cache|CacheStorage|caches|Cookie\w*|cookieStore|Lock|LockManager|FileSystem\w*|WebTransport\w*)$/,
      /^(showOpenFilePicker|showSaveFilePicker|showDirectoryPicker|webkitRequestFileSystem|webkitResolveLocalFileSystemURL)$/,
      /^(ServiceWorker\w*|NavigationPreloadManager|Push\w*|BackgroundFetch\w*|SyncManager|PeriodicSyncManager)$/,
    ],
  },
  {
    name: "Graphics, media",
    patterns: [
      /^(SVG|WebGL|GPU|WGSL|Canvas|OffscreenCanvas|ImageBitmap|RTC|webkitRTC|Encoded|Speech|webkitSpeech)/,
      /^(ImageData|Path2D|TextMetrics|createImageBitmap|Image|Audio|MathMLElement)$/,
      /^HTML(Canvas|Image|Video|Audio|Media|Source|Track|Picture|Map|Area|Embed|Object|Param)Element$/,
      /^(Media|Audio|Video|webkitMedia)/,
      /^(ImageDecoder|ImageTrack\w*|ImageCapture|TextTrack\w*|VTTCue|TimeRanges|TrackEvent|SourceBuffer\w*)$/,
      /^(PictureInPicture\w*|DocumentPictureInPicture\w*|documentPictureInPicture|RemotePlayback|speechSynthesis)$/,
      /^(PeriodicWave|BaseAudioContext|OfflineAudio\w*|\w+Node|Ink|DelegatedInkTrailPresenter|EyeDropper)$/,
      /^(CaptureController|CropTarget|RestrictionTarget|ElementImage|ChapterInformation|BrowserCaptureMediaStreamTrack)$/,
      /^OverconstrainedError$/,
    ],
  },
  {
    name: "Device and platform",
    patterns: [
      /^(Navigator\w*|navigator|clientInformation|Clipboard|ClipboardItem|Permissions\w*|PermissionStatus)$/,
      /^(Geolocation\w*|Gamepad\w*|\w*Sensor|SensorErrorEvent|Accelerometer|Gyroscope|DeviceMotion\w*|DeviceOrientation\w*)$/,
      /^(DevicePosture|Bluetooth\w*|USB\w*|HID\w*|Serial\w*|MIDI\w*|XR\w*|BatteryManager|WakeLock\w*)$/,
      /^(Keyboard|KeyboardLayoutMap|VirtualKeyboard\w*|InputDevice\w*|Presentation\w*|Payment\w*)$/,
      /Credential\w*$|^(Authenticator\w*|Identity\w*|NavigatorLogin|CredentialsContainer)$/,
      /^(Notification|ScreenDetail\w*|getScreenDetails|IdleDetector|Pressure\w*|NetworkInformation)$/,
      /^(UserActivation|Plugin\w*|MimeType\w*|Launch\w*|launchQueue|WindowControlsOverlay\w*)$/,
      /^(LanguageDetector|LanguageModel|Summarizer|Translator|FontData|queryLocalFonts|CreateMonitor)$/,
      /^(Fence\w*|fence|FencedFrameConfig|crashReport|CrashReportContext|chrome|viewport|Viewport)$/,
      /^(Report\w*|ReportingObserver|\w+ReportBody|FeaturePolicy|PermissionsPolicy|FragmentDirective)$/,
      /^(BeforeInstallPromptEvent|InstallResultEvent)$/,
      /^HTML(Camera|Microphone|Geolocation|Install|UserMedia|FencedFrame)Element$/,
    ],
  },
  {
    name: "Events",
    patterns: [
      /^(Event|EventTarget|addEventListener|removeEventListener|dispatchEvent|reportError)$/,
      /^(Touch|TouchList|DataTransfer\w*)$/,
      /Event$/,
    ],
  },
  {
    name: "DOM",
    patterns: [
      /^(Node|Element|Document|XMLDocument|HTMLDocument|DocumentFragment|DocumentType|Attr|NamedNodeMap)$/,
      /^(CharacterData|Text|Comment|CDATASection|ProcessingInstruction|ShadowRoot|Window|document)$/,
      /^(DOMParser|XMLSerializer|DOMImplementation|DOMException|DOMError|DOMStringList|DOMStringMap|DOMTokenList)$/,
      /^(NodeList|HTMLCollection|HTMLAllCollection|NodeFilter|NodeIterator|TreeWalker)$/,
      /^(MutationObserver|MutationRecord|WebKitMutationObserver|AbstractRange|Range|StaticRange|NodeRange|OpaqueRange)$/,
      /^(AbortController|AbortSignal|CustomElementRegistry|customElements|ElementInternals|CustomStateSet)$/,
      /^(XPath\w*|Sanitizer|Trusted\w*|trustedTypes)$/,
      /^HTML\w*Element$/,
    ],
  },
];

export const OTHER = "Other";

/** The order of the page, which is §11's. */
export const PAGE_ORDER = [
  "DOM", "Events", "CSSOM", "Geometry", "Timing", "Network, storage", "Graphics, media", "Forms, editing",
  "Window and navigation", "Device and platform", OTHER,
];

/** The area a window name is listed under. */
export function areaOf(name) {
  for (const area of AREAS) {
    if (area.patterns.some((pattern) => pattern.test(name))) return area.name;
  }
  return OTHER;
}

const ACRONYMS = [
  "webkitSpeech", "webkit", "WebKit", "WebGL2", "WebGL", "WebTransport", "WebSocket", "SVG", "HTML", "CSS", "GPU",
  "RTC", "XR", "USB", "HID", "MIDI", "IDB", "DOM", "XML", "XPath", "VTT", "URL", "UA",
];
const SUFFIXES = ["Node", "Sensor", "Credential"];

/**
 * The family a name belongs to, for summing up long lists: a known prefix
 * such as `SVG` or `WebGL` (returned as `SVG…`), a known suffix such as the
 * `…Node` of Web Audio's nodes, or else its first word (`Performance…`).
 */
export function familyOf(name) {
  const suffix = SUFFIXES.find((end) => name.endsWith(end) && name.length > end.length);
  if (suffix !== undefined) return `…${suffix}`;
  const acronym = ACRONYMS.find((prefix) => name.startsWith(prefix) && name.length > prefix.length);
  const word = acronym ?? name.match(/^[A-Z]?[a-z0-9]+|^[A-Z]+(?=[A-Z][a-z])|^[A-Z]+/)?.[0] ?? name;
  return `${word}…`;
}
