use crate::db::Marker;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerSeverity {
    Warning,
    Error,
}

/// Returns `true` for standard ECMAScript, browser/DOM, Web API, and Qooxdoo built-in globals
/// that should never be flagged as unresolved symbols.
pub fn is_known_global(name: &str) -> bool {
    matches!(
        name,
        // ECMAScript core & built-ins
        "Object"
            | "Function"
            | "Boolean"
            | "Symbol"
            | "Error"
            | "EvalError"
            | "RangeError"
            | "ReferenceError"
            | "SyntaxError"
            | "TypeError"
            | "URIError"
            | "AggregateError"
            | "Number"
            | "BigInt"
            | "Math"
            | "Date"
            | "String"
            | "RegExp"
            | "Array"
            | "Int8Array"
            | "Uint8Array"
            | "Uint8ClampedArray"
            | "Int16Array"
            | "Uint16Array"
            | "Int32Array"
            | "Uint32Array"
            | "Float16Array"
            | "Float32Array"
            | "Float64Array"
            | "BigInt64Array"
            | "BigUint64Array"
            | "Map"
            | "Set"
            | "WeakMap"
            | "WeakSet"
            | "WeakRef"
            | "FinalizationRegistry"
            | "ArrayBuffer"
            | "SharedArrayBuffer"
            | "Atomics"
            | "DataView"
            | "JSON"
            | "Promise"
            | "Reflect"
            | "Proxy"
            | "Intl"
            | "WebAssembly"
            | "globalThis"
            | "undefined"
            | "NaN"
            | "Infinity"
            | "arguments"
            | "eval"
            | "isFinite"
            | "isNaN"
            | "parseFloat"
            | "parseInt"
            | "decodeURI"
            | "decodeURIComponent"
            | "encodeURI"
            | "encodeURIComponent"
            | "escape"
            | "unescape"
            | "structuredClone"
            | "queueMicrotask"
            // Browser / DOM / Web APIs
            | "window"
            | "self"
            | "top"
            | "parent"
            | "frames"
            | "opener"
            | "document"
            | "navigator"
            | "location"
            | "history"
            | "screen"
            | "console"
            | "performance"
            | "crypto"
            | "caches"
            | "indexedDB"
            | "localStorage"
            | "sessionStorage"
            | "devicePixelRatio"
            | "innerWidth"
            | "innerHeight"
            | "outerWidth"
            | "outerHeight"
            | "scrollX"
            | "scrollY"
            | "pageXOffset"
            | "pageYOffset"
            | "getComputedStyle"
            | "getSelection"
            | "matchMedia"
            | "requestAnimationFrame"
            | "cancelAnimationFrame"
            | "requestIdleCallback"
            | "cancelIdleCallback"
            | "setTimeout"
            | "clearTimeout"
            | "setInterval"
            | "clearInterval"
            | "setImmediate"
            | "clearImmediate"
            | "alert"
            | "confirm"
            | "prompt"
            | "open"
            | "close"
            | "print"
            | "focus"
            | "blur"
            | "atob"
            | "btoa"
            | "fetch"
            | "Headers"
            | "Request"
            | "Response"
            | "URL"
            | "URLSearchParams"
            | "FormData"
            | "Blob"
            | "File"
            | "FileReader"
            | "FileList"
            | "XMLHttpRequest"
            | "ActiveXObject"
            | "WebSocket"
            | "EventSource"
            | "AbortController"
            | "AbortSignal"
            | "Event"
            | "CustomEvent"
            | "UIEvent"
            | "MouseEvent"
            | "PointerEvent"
            | "TouchEvent"
            | "KeyboardEvent"
            | "FocusEvent"
            | "InputEvent"
            | "WheelEvent"
            | "DragEvent"
            | "ClipboardEvent"
            | "MessageEvent"
            | "ErrorEvent"
            | "ProgressEvent"
            | "StorageEvent"
            | "PopStateEvent"
            | "HashChangeEvent"
            | "PromiseRejectionEvent"
            | "EventTarget"
            | "Node"
            | "NodeList"
            | "Element"
            | "HTMLElement"
            | "HTMLCanvasElement"
            | "HTMLImageElement"
            | "HTMLInputElement"
            | "HTMLIFrameElement"
            | "HTMLScriptElement"
            | "HTMLStyleElement"
            | "HTMLVideoElement"
            | "HTMLAudioElement"
            | "SVGElement"
            | "Document"
            | "DocumentFragment"
            | "CharacterData"
            | "Text"
            | "Comment"
            | "Range"
            | "Selection"
            | "ShadowRoot"
            | "CSSStyleSheet"
            | "CSSRule"
            | "CSS"
            | "DOMParser"
            | "XMLSerializer"
            | "XSLTProcessor"
            | "DOMException"
            | "DOMRect"
            | "DOMMatrix"
            | "MutationObserver"
            | "IntersectionObserver"
            | "ResizeObserver"
            | "PerformanceObserver"
            | "FontFace"
            | "Image"
            | "Audio"
            | "Option"
            | "Worker"
            | "SharedWorker"
            | "MessageChannel"
            | "BroadcastChannel"
            | "Notification"
            | "Clipboard"
            | "MediaQueryList"
            | "CanvasRenderingContext2D"
            | "WebGLRenderingContext"
            | "WebGL2RenderingContext"
            | "OffscreenCanvas"
            | "ImageBitmap"
            | "ImageData"
            | "Path2D"
            | "AudioContext"
            | "ReadableStream"
            | "WritableStream"
            | "TransformStream"
            | "TextEncoder"
            | "TextDecoder"
            | "DataTransfer"
            | "Touch"
            | "TouchList"
            | "Gamepad"
            | "ClipboardItem"
            // CommonJS / legacy environment shims handled by Qooxdoo / bundler
            | "require"
            | "module"
            | "exports"
            | "global"
            | "qx"
            | "qxWeb"
            | "q"
            | "describe"
            | "it"
            | "before"
            | "after"
            | "beforeEach"
            | "afterEach"
            | "opera"
            | "chrome"
            | "safari"
            | "Components"
            | "java"
            | "Packages"
            | "importScripts"
            | "postMessage"
            | "addEventListener"
            | "removeEventListener"
            | "dispatchEvent"
            | "onmessage"
            | "onerror"
            | "createImageBitmap"
            | "CSSStyleDeclaration"
            | "StyleSheet"
            | "XDomainRequest"
            | "clipboardData"
            | "event"
            | "external"
            | "WebKitMutationObserver"
            | "MozMutationObserver"
            | "MSApp"
            | "MSInputMethodContext"
            | "MSPointerEvent"
            | "MSGesture"
            | "webkitRequestAnimationFrame"
            | "mozRequestAnimationFrame"
            | "webkitURL"
            | "mozIndexedDB"
            | "webkitIndexedDB"
            | "msIndexedDB"
            | "FileReaderSync"
            | "Geolocation"
            | "VisualViewport"
            | "Pointer"
    )
}

pub fn marker_severity(msg_id: &str) -> MarkerSeverity {
    match msg_id {
        "qx.tool.compiler.class.unresolvedClass" | "qx.tool.compiler.class.fatalCompileError" => {
            MarkerSeverity::Error
        }
        _ => MarkerSeverity::Warning,
    }
}

/// Formats a `Marker` in standard Qooxdoo compiler output style:
/// `desk.FileBrowser2: [1074,7] warning: Unresolved use of symbol _.indexOf`
pub fn format_marker(class_name: &str, marker: &Marker) -> String {
    let sev = match marker_severity(&marker.msg_id) {
        MarkerSeverity::Error => "error",
        MarkerSeverity::Warning => "warning",
    };
    let pos = marker
        .pos
        .as_ref()
        .map(|p| format!("[{},{}] ", p.start.line, p.start.column.unwrap_or(0)))
        .unwrap_or_default();
    let arg0 = marker
        .args
        .as_ref()
        .and_then(|a| a.first())
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let msg = match marker.msg_id.as_str() {
        "qx.tool.compiler.symbol.unresolved" => format!("Unresolved use of symbol {arg0}"),
        "qx.tool.compiler.translate.invalidMessageId" => {
            "Cannot interpret message ID".to_string()
        }
        "qx.tool.compiler.class.blockedMangle" => {
            format!("Cannot mangle private {arg0} (used as string before identifier)")
        }
        "qx.tool.compiler.class.unresolvedClass" => format!("Unresolved class {arg0}"),
        other => {
            if arg0.is_empty() {
                other.to_string()
            } else {
                format!("{other}: {arg0}")
            }
        }
    };
    format!("{class_name}: {pos}{sev}: {msg}")
}

/// Formats a missing CommonJS/ESM `require()` error in Qooxdoo style.
pub fn format_missing_module(spec: &str, required_from: &[String]) -> String {
    let mut out = format!("ERROR: could not locate require()d module: \"{spec}\"");
    if !required_from.is_empty() {
        out.push_str("\n  required from:");
        for loc in required_from {
            out.push_str(&format!("\n    {loc}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{LineCol, MarkerPos};
    use serde_json::json;

    #[test]
    fn recognizes_standard_globals() {
        assert!(is_known_global("window"));
        assert!(is_known_global("document"));
        assert!(is_known_global("Array"));
        assert!(is_known_global("Promise"));
        assert!(is_known_global("WebGL2RenderingContext"));
        assert!(is_known_global("fetch"));
        assert!(!is_known_global("_"));
        assert!(!is_known_global("process"));
        assert!(!is_known_global("loadSass"));
        assert!(!is_known_global("someTypoGlobal"));
    }

    #[test]
    fn formats_markers_and_missing_modules() {
        let m = Marker {
            msg_id: "qx.tool.compiler.symbol.unresolved".to_string(),
            pos: Some(MarkerPos {
                start: LineCol { line: 1074, column: Some(7) },
                end: Some(LineCol { line: 1074, column: Some(16) }),
            }),
            args: Some(vec![json!("_.indexOf")]),
        };
        assert_eq!(
            format_marker("desk.FileBrowser2", &m),
            "desk.FileBrowser2: [1074,7] warning: Unresolved use of symbol _.indexOf"
        );
        assert_eq!(
            format_missing_module(
                "desk-ui/source/ext/VTKLoader.js",
                &["desk.core.AddLibs:54".to_string()]
            ),
            "ERROR: could not locate require()d module: \"desk-ui/source/ext/VTKLoader.js\"\n  required from:\n    desk.core.AddLibs:54"
        );
    }
}
