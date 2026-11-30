import AppKit

/// A scroll view whose two-finger swipe left or right goes back or forward, as in Finder and
/// Safari (Windows has the mouse's back and forward buttons; issue 430). It follows the
/// system's Trackpad › "Swipe between pages" (NSEvent.isSwipeTrackingFromScrollEventsEnabled)
/// and Settings › Behaviours › "Swipe to go back and forward". A list that can still scroll
/// sideways in that direction scrolls first; the swipe takes over at its edge.
@MainActor
final class SwipeScrollView: NSScrollView {
    /// Back (true) or forward (false), and whether there is somewhere to go.
    var onSwipe: ((Bool) -> Void)?
    var canSwipe: ((Bool) -> Bool)?

    /// The gesture under way has not shown its direction yet: on macOS 26 its first event
    /// (.began) often has no movement at all, which only the next ones show (issue 430).
    private var undecided = false
    /// A tracked swipe is under way; its scroll events must stay away from NSScrollView or they
    /// start an ordinary scroll and cancel the swipe (issue 430).
    private var tracking = false
    /// Navigation already fired. Keep swallowing the rest of this gesture, but do not hold up
    /// the next one: on macOS 26 the end of a tracked swipe arrives as a phase=0 update.
    private var finishing = false

    override func scrollWheel(with event: NSEvent) {
        if tracking || finishing {
            if event.phase == .ended || event.phase == .cancelled {
                tracking = false
                finishing = false
                undecided = false
                return
            }
            if finishing, event.phase == .began {
                // A missed end must not lock the next gesture out.
                tracking = false
                finishing = false
                undecided = true
            } else {
                return
            }
        }
        if event.phase == .ended || event.phase == .cancelled {
            undecided = false
            return super.scrollWheel(with: event)
        }
        if event.phase == .began { undecided = true }
        guard undecided, event.phase == .began || event.phase == .changed else { return super.scrollWheel(with: event) }
        let dx = event.scrollingDeltaX, dy = event.scrollingDeltaY
        // nothing moved yet: wait for the next event of this gesture
        if dx == 0 && dy == 0 { return super.scrollWheel(with: event) }
        undecided = false
        guard AppSettings.swipeNavigation, NSEvent.isSwipeTrackingFromScrollEventsEnabled, abs(dx) > abs(dy), onSwipe != nil else {
            return super.scrollWheel(with: event)
        }
        // fingers moving right (a positive delta) is "back", as in Safari and Finder
        let back = dx > 0
        guard canSwipe?(back) ?? false, !canScrollSideways(towardsStart: back) else { return super.scrollWheel(with: event) }
        let canBack = canSwipe?(true) ?? false, canForward = canSwipe?(false) ?? false
        var done = false
        tracking = true
        event.trackSwipeEvent(
            options: [.lockDirection, .clampGestureAmount], dampenAmountThresholdMin: canForward ? -1 : 0, max: canBack ? 1 : 0
        ) { [weak self] amount, phase, isComplete, _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                if done {
                    if phase == .ended || phase == .cancelled { self.finishing = false }
                    return
                }
                // The completing update comes as phase=0 with isComplete set; an earlier
                // .ended/.cancelled callback can still carry a much smaller amount.
                guard isComplete || abs(amount) >= 0.2 else { return }
                done = true
                self.tracking = false
                self.finishing = true
                self.undecided = false
                let goBack = amount != 0 ? amount > 0 : back
                self.onSwipe?(goBack)
            }
        }
    }

    /// The document can still move sideways towards its start (back) or its end (forward).
    private func canScrollSideways(towardsStart: Bool) -> Bool {
        guard let doc = documentView else { return false }
        let visible = contentView.bounds, width = doc.frame.width
        guard width > visible.width + 1 else { return false }
        return towardsStart ? visible.minX > 0.5 : visible.maxX < width - 0.5
    }
}
