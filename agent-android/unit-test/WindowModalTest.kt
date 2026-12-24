package dev.mobipilot.agent

import dev.mobipilot.agent.codec.Bounds
import dev.mobipilot.agent.codec.WindowType

/** Host-JVM checks of the Android window classification used by Semantics. */
fun main() {
    val full = Bounds(0, 0, 1080, 2400)
    val rounded = Bounds(0, 0, 1079, 2399)
    val inset = Bounds(100, 780, 980, 1620)

    fun modal(
        frame: Bounds,
        type: Int = WindowType.APPLICATION,
        active: Boolean = true,
        focused: Boolean = true,
        pictureInPicture: Boolean = false,
        lowerApplication: Boolean = false,
        width: Int = 1080,
        height: Int = 2400,
    ): Boolean = WindowModal.isModal(
        type, pictureInPicture, width, height,
        bounds = { frame },
        activeAndFocused = { active && focused },
        hasLowerApplication = { lowerApplication },
    )

    fun expect(name: String, expected: Boolean, actual: Boolean) {
        check(expected == actual) { "$name: expected modal=$expected, got modal=$actual" }
        println("PASS $name")
    }

    expect("normal fullscreen application", false, modal(full))
    expect("Redmi full activity with both trailing edges one pixel short", false, modal(rounded))
    expect("letterboxed application spanning the width", false, modal(Bounds(0, 100, 1080, 2200)))
    expect("inset application AlertDialog", true, modal(inset))
    expect("inset system permission dialog", true, modal(inset, WindowType.SYSTEM))
    expect("system window does not receive the application-only exception", true, modal(rounded, WindowType.SYSTEM))
    expect("inactive application is not exempted", true, modal(rounded, active = false))
    expect("unfocused application is not exempted", true, modal(rounded, focused = false))
    expect("window inset at the leading edges is not exempted", true, modal(Bounds(1, 1, 1079, 2399)))
    expect("window inset two pixels from one trailing edge is not exempted", true, modal(Bounds(0, 0, 1078, 2399)))
    expect("picture-in-picture is not a modal", false, modal(inset, pictureInPicture = true))
    expect("inset overlay with a lower interactive application is not a modal", false, modal(inset, lowerApplication = true))
    expect("unknown window type is not a modal", false, modal(inset, WindowType.UNKNOWN))
}
