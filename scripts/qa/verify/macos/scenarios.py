"""Compare the owned document with Gram's responses to the recorded keys."""
import re

PASSAGE = "Teh peoples jumps evertime their workin were they are staying.\n\ni’ve been thinging about christmas allday"
CONTROL = "We was waiting. Fix teh quick fox."
ACCEPTED = "We were waiting. Fix teh quick fox."
CLEAN = "The meeting starts at noon."
LEFT, RIGHT = "Teh start.\n\n", "\n\nTeh end."
BOUNDED = LEFT + PASSAGE + RIGHT
APPEND = "\n\nFix teh quick fox."
CASES = "setup fix repeat selection review rewrite undo focus append clean meaning".split()
FIX_RESULT = r"[1-9]\d* fixed|Nothing to fix"
CARD = r"Review (\d+)/(\d+)"
REVIEWS = ("review_before", "review_long", "review_after")


class Failure(Exception):
    """An observation disproved a case. Continue with independent scenarios."""


def expect(condition, detail):
    if not condition:
        raise Failure(detail)


def check_passage(text):
    return bool(re.fullmatch(
        r"The people jump every time (?:they’re|they're|they are) working where they are staying\."
        r"\n\nI’ve been thinking about Christmas all day\.", text))


def selected(text):
    expect(text.startswith(LEFT) and text.endswith(RIGHT), "Selection boundaries changed.")
    return text[len(LEFT):-len(RIGHT)]


def corrected(label, text):
    return bool(re.fullmatch(r"[1-9]\d* fixed", label)) and check_passage(text)


def compare_meaning(text):
    if re.search(r"\b(?:train\w*|railway|railroad)\b", text, re.I):
        return "fail", "Rewrite invented a train journey."
    if not re.search(r"\bChristmas\b", text, re.I):
        return "fail", "Rewrite lost Christmas."
    return "review", "Compare Fix and both Rewrite previews with the original for meaning and invented facts."


def review_steps(driver, control, label, text):
    """Review totals can grow as later sentences arrive. Use the final observed count."""
    original = CONTROL if control else PASSAGE
    match = re.fullmatch(CARD, label)
    expect(match and match[1] == "1" and text == original, "Review did not start on the unchanged field.")
    total = int(match[2])
    expect(2 <= total <= len(original), "Review did not offer several corrections.")
    for step in range(1, total + 1):
        accept = step == (1 if control else total)
        last = step == total
        expected = f"1 fixed · {total - 1} skipped" if last else f"Review {step + 1}/{total}"
        label, text = driver.press("enter" if accept else "skip", r"\d+ fixed.*" if last else CARD)
        expect(label == expected, "Review skipped a card, changed its total or reported a partial result.")
        if not last:
            expect(text == (ACCEPTED if control else original), "Unexpected edit before the last card.")
    return text


def run_cases(driver, report):
    restored = set()

    def restore(source, original):
        driver.begin("undo")
        report.event("undo", source=source, expected=original)
        try:
            label, text = driver.press("undo", "idle")
            expect(label == "idle" and text == original, "One Cmd+Z did not restore the exact original.")
        except Failure as error:
            report.record("undo", "fail", f"{source}: {error}")
        else:
            restored.add(source)
            report.event("undo", source=source, restored=True)

    def attempt(case, action):
        driver.begin(case)
        try:
            action()
        except Failure as error:
            report.record(case, "fail", str(error))

    def result(case, ok, detail):
        report.record(case, "pass" if ok else "fail", detail if not ok else "Verified field and Gram response.")

    def fix():
        driver.seed(PASSAGE)
        label, first = driver.press("fix", FIX_RESULT)
        result("fix", corrected(label, first), "One Fix did not correct both paragraphs through all day.")
        attempt("repeat", lambda: repeat(first))

    def repeat(first):
        # During the Undo window Gram can reuse the result without a new trigger.
        driver.wait_idle()
        before = driver.state()["text"]
        label, second = driver.press("fix", FIX_RESULT)
        if label != "Nothing to fix" or first != before or first != second:
            report.record("repeat", "fail", "The second Fix or the wait changed the first result.")
        elif report.passed("fix"):
            report.record("repeat", "pass", "Second Fix left both corrected paragraphs identical.")
        else:
            report.record("repeat", "blocked", "No complete first Fix to confirm repeat behavior.")

    def fix_undo():
        # A separate full batch keeps this Cmd+Z inside the original four-second lease.
        driver.seed(PASSAGE)
        label, text = driver.press("fix", FIX_RESULT)
        expect(corrected(label, text), "No complete two-paragraph Fix for Undo.")
        restore("fix", PASSAGE)

    def selection():
        driver.seed(BOUNDED, len(LEFT), len(PASSAGE))
        label, text = driver.press("fix", FIX_RESULT)
        bounded = text.startswith(LEFT) and text.endswith(RIGHT)
        result("selection", bounded and corrected(label, selected(text)),
               "Selection Fix missed a correction or changed surrounding text.")
        if text != BOUNDED:
            restore("selection", BOUNDED)

    def clean():
        driver.seed(CLEAN)
        label, text = driver.press("fix", FIX_RESULT)
        result("clean", label == "Nothing to fix" and text == CLEAN, "Clean sentence changed or was not confirmed.")

    def append():
        driver.seed(PASSAGE)
        label, first = driver.press("fix", FIX_RESULT)
        expect(corrected(label, first), "Initial correction for the appended paragraph was incomplete.")
        driver.append(APPEND)
        label, text = driver.press("fix", FIX_RESULT)
        result("append", re.fullmatch(r"[1-9]\d* fixed", label) and text == first + "\n\nFix the quick fox.",
               "New paragraph, spacing or earlier corrected paragraphs differ.")
        if text != first + APPEND:
            restore("append", first + APPEND)

    def review_case(source):
        control = source != "review_long"
        original = CONTROL if control else PASSAGE
        expected = ACCEPTED if control else PASSAGE.replace("allday", "all day.")

        def geometry(phase):
            state = driver.state(review_geometry=True)
            report.event(source, phase=phase, fixture_pt=state["fixture_pt"])

        def failed(detail):
            report.event(source, status="fail", detail=detail)
            if "review" not in report.rows:
                report.record("review", "fail", f"{source}: {detail}")

        driver.begin(source)
        driver.seed(original)
        geometry("before")
        try:
            label, text = driver.press("review", CARD)
        except Failure as error:
            # Preserve the refusal even if the next guard stops the run.
            failed(str(error))
            geometry("after")
            return
        geometry("after")
        try:
            text = review_steps(driver, control, label, text)
        except Failure as error:
            failed(str(error))
            return
        report.event(source, expected=expected, observed=text)
        if text != expected:
            failed("An accepted or skipped correction differs.")
        if text != original:
            restore(source, original)
        if text == expected:
            if source in restored:
                report.event(source, status="pass")
            else:
                failed("One Cmd+Z did not restore the exact original.")

    def rewrite():
        driver.seed(BOUNDED, len(LEFT), len(PASSAGE))
        _, text = driver.press("rewrite", "Rewrite ready")
        expect(text == BOUNDED and driver.tone() is None, "Expected the original and default Concise tone.")
        label, text = driver.press("tab", "Rewrite ready")
        expect(label == "Rewrite ready" and text == BOUNDED and driver.tone() == "Friendly",
               "First Tab did not produce a Friendly preview with the original unchanged.")
        _, text = driver.press("enter", "Rewritten")
        try:
            body = selected(text)
            paragraphs = body.split("\n\n")
            expect(body != PASSAGE and len(paragraphs) == 2 and
                   all(part.strip() and part.strip() == part and not re.search(r"[\n\r\t]", part)
                       for part in paragraphs),
                   "Rewrite unchanged, blank line lost or extra input in the selection.")
            report.record("meaning", *compare_meaning(body), evidence="rewrite")
            # GRAM_TRACE_SURFACES emits only the card state. Never infer the preview from the write.
            report.record("rewrite", "review", "Friendly and one write observed. Compare preview text manually.")
        finally:
            if text != BOUNDED:
                restore("rewrite", BOUNDED)

    attempt("fix", fix)
    attempt("undo", fix_undo)
    attempt("selection", selection)
    attempt("clean", clean)
    attempt("append", append)
    for source in REVIEWS:
        review_case(source)
    if "review" not in report.rows:
        report.record("review", "pass", "Both reverse controls and the long Review matched, including Undo.")
    attempt("rewrite", rewrite)
    driver.state()
    if "meaning" not in report.rows:
        report.record("meaning", "blocked", "No complete Rewrite to compare.")
    if "undo" not in report.rows:
        missing = {"fix", "selection", "append", *REVIEWS, "rewrite"} - restored
        if missing:
            report.record("undo", "blocked", "No confirmed Undo after " + ", ".join(sorted(missing)))
        else:
            report.record("undo", "pass", "Each Cmd+Z restored the full original field.")
    if "focus" in report.rows:
        return
    if all(report.passed(case) for case in ("fix", "review")) and report.rows["rewrite"]["status"] == "review":
        report.record("focus", "pass", "AppKit retained the same key window and first responder.")
    else:
        report.record("focus", "blocked", "Could not demonstrate focus through all three actions.")
