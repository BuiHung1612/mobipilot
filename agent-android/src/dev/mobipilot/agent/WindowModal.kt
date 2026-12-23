package dev.mobipilot.agent

import dev.mobipilot.agent.codec.Bounds
import dev.mobipilot.agent.codec.WindowType

/** The geometry check for application and system windows. */
object WindowModal {
    inline fun isModal(
        type: Int,
        pictureInPicture: Boolean,
        width: Int,
        height: Int,
        bounds: () -> Bounds,
        activeAndFocused: () -> Boolean,
        hasLowerApplication: () -> Boolean,
    ): Boolean {
        if (pictureInPicture || (type != WindowType.APPLICATION && type != WindowType.SYSTEM)) return false
        val frame = bounds()
        val spansWidth = frame.left <= 0 && frame.right >= width
        val spansHeight = frame.top <= 0 && frame.bottom >= height
        if (spansWidth || spansHeight) return false

        // On the Redmi K70 Pro a full-size activity can report (0, 0, width - 1,
        // height - 1), while DisplayInfo reports the full dimensions. Recognize
        // this exact edge pattern only for the active, focused application.
        // Do not alter the actual window bounds or relax detection of system dialogs.
        if (type == WindowType.APPLICATION && width > 1 && height > 1 &&
            frame.left == 0 && frame.top == 0 && frame.right == width - 1 && frame.bottom == height - 1 &&
            activeAndFocused()
        ) return false

        return !hasLowerApplication()
    }
}
