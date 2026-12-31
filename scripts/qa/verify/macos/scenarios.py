"""The AppKit document and Gram's own surface events must agree."""
import re

PASSAGE = "Teh peoples jumps evertime their workin were they are staying.\n\ni’ve been thinging about christmas allday"
TEXT = "We are currently in the process of testing the new editor."
REVIEW = "We was waiting. Fix teh quick fox."
REVIEWED = "We were waiting. Fix teh quick fox."
CLEAN = "We were waiting."
BAD = "We was waiting."
LEFT, RIGHT = "Teh start.\n\n", "\n\nTeh end."
APPEND = "\n\nFix teh quick fox."
CASES = "setup fix repeat selection review rewrite undo focus append clean meaning".split()


def check_passage(text):
    return bool(re.fullmatch(
        r"The people jump every time (?:they’re|they're|they are) working where they are staying\."
        r"\n\nI’ve been thinking about Christmas all day\.", text))


def meaning(text):
    if (text == TEXT or "\n" in text or "\t" in text
            or re.search(r"\btrain\w*", text, re.I)
            or not re.search(r"\btest(?:ing)?\b.*\bnew editor\b", text, re.I)):
        return "fail", "Rewrite unchanged, off topic or missing the new editor test."
    return "review", "Compare the recorded Rewrite with the original for meaning and invented details."


def validate(action, label, actual, tone=None):
    if action == "review":
        return label == "1 fixed · 1 skipped" and actual == REVIEWED
    if action == "tab":
        return label == "Rewrite ready" and actual == TEXT and tone == "Friendly"
    if action == "fix":
        return check_passage(actual) and bool(re.fullmatch(r"[1-9]\d* fixed", label))
    if action == "selection":
        return actual == LEFT + CLEAN + RIGHT and label == "1 fixed"
    if action == "append":
        return actual == CLEAN + "\n\nFix the quick fox." and label == "1 fixed"
    raise ValueError(action)


class Failure(Exception):
    """An observation disproved a case. Continue with independent scenarios."""


def expect(condition, detail):
    if not condition:
        raise Failure(detail)


def run_cases(driver, report):
    def record(case, action):
        driver.begin(case)
        try:
            action()
        except Failure as error:
            report.record(case, "fail", str(error))
            return False
        if case == "repeat" and not report.passed("fix"):
            report.record(case, "blocked", "No complete first Fix to confirm repeat behavior.")
            return False
        report.record(case, "pass", "Observed the shortcut, Gram response and editor state.")
        return True

    def fix():
        driver.seed(PASSAGE)
        label, text = driver.press("fix", r"\d+ fixed.*|Nothing to fix")
        expect(validate("fix", label, text), "One Fix did not correct both paragraphs exactly.")

    def repeat():
        previous = driver.state()["text"]
        # Let the first Undo lease expire. Inside it, Gram can reuse a result silently.
        driver.wait_idle()
        label, text = driver.press("fix", r"\d+ fixed.*|Nothing to fix")
        expect(label == "Nothing to fix" and text == previous, "Second Fix changed the result.")

    def selection():
        driver.seed(LEFT + BAD + RIGHT, len(LEFT), len(BAD))
        label, text = driver.press("fix", r"\d+ fixed.*|Nothing to fix")
        expect(validate("selection", label, text), "Fix did not stay inside the selection.")

    def clean():
        driver.seed(CLEAN)
        label, text = driver.press("fix", r"\d+ fixed.*|Nothing to fix")
        expect(label == "Nothing to fix" and text == CLEAN, "Clean text did not stay clean.")

    def append():
        if not report.passed("clean"):
            driver.seed(CLEAN)
        driver.append(APPEND)
        label, text = driver.press("fix", r"\d+ fixed.*|Nothing to fix")
        expect(validate("append", label, text), "Fix missed the new paragraph or changed its prefix.")

    def undo():
        driver.seed(BAD)
        label, text = driver.press("fix", r"\d+ fixed.*|Nothing to fix")
        expect(label == "1 fixed" and text == CLEAN, "Undo prerequisite Fix failed.")
        _, text = driver.press("undo", "idle")
        expect(text == BAD, "One Cmd+Z did not restore the original.")

    def review():
        driver.seed(REVIEW)
        _, text = driver.press("review", "Review 1/2")
        expect(text == REVIEW, "Review changed text before Enter.")
        _, text = driver.press("enter", "Review 2/2")
        expect(text == REVIEWED, "Enter did not accept only the first correction.")
        label, text = driver.press("skip", r"\d+ fixed.*")
        expect(validate("review", label, text), "Shift+Enter did not skip the second correction.")

    def rewrite():
        driver.seed(TEXT, 0, len(TEXT))
        _, text = driver.press("rewrite", "Rewrite ready")
        expect(text == TEXT and driver.tone() is None, "Expected the original and default Concise tone.")
        label, text = driver.press("tab", "Rewrite ready")
        expect(validate("tab", label, text, driver.tone()), "First Tab did not produce a Friendly preview.")
        _, text = driver.press("enter", "Rewritten")
        expect(text.strip() and text != TEXT and not re.search(r"[\n\r\t]", text),
               "Enter did not replace the selection cleanly.")
        report.record("meaning", *meaning(text), evidence="rewrite")

    for action in (fix, repeat, selection, clean, append, undo, review, rewrite):
        record(action.__name__, action)
    driver.state()
    if not report.passed("rewrite"):
        report.record("meaning", "blocked", "No confirmed Rewrite to compare.")
    if all(report.passed(case) for case in ("fix", "review", "rewrite")):
        report.record("focus", "pass", "AppKit retained the same key window and first responder.")
    else:
        report.record("focus", "blocked", "Could not demonstrate focus through all three actions.")
