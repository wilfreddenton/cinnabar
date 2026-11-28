//! Hand external links to the default iOS handler and return UIKit's actual result.

use std::sync::mpsc;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::{MainThreadMarker, runtime::Bool};
use objc2_foundation::{NSDictionary, NSString, NSURL};
use objc2_ui_kit::UIApplication;

/// Called by the browser workers. UIKit must start the handoff on the main thread,
/// which must remain free to deliver its completion and process the app's return.
pub(super) fn open_url(url: &str) -> bool {
    if MainThreadMarker::new().is_some() {
        tracing::error!("the synchronous URL opener requires a worker thread");
        return false;
    }
    let url = url.to_owned();
    let (sent, received) = mpsc::channel();
    DispatchQueue::main().exec_async(move || {
        let Some(main) = MainThreadMarker::new() else {
            return;
        };
        let Some(url) = NSURL::URLWithString(&NSString::from_str(&url)) else {
            return;
        };
        if url.scheme().is_none() {
            return;
        }
        let completion = RcBlock::new(move |opened: Bool| {
            let _ = sent.send(opened.as_bool());
        });
        // SAFETY: the empty options dictionary has no untyped values.
        unsafe {
            UIApplication::sharedApplication(main).openURL_options_completionHandler(
                &url,
                &NSDictionary::new(),
                Some(&completion),
            );
        }
    });
    received.recv().unwrap_or(false)
}
