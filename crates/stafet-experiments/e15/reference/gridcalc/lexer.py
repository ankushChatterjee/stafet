"""Formula text -> tokens."""
import re
from collections import namedtuple

from gridcalc.refs import RefError, normalize_ref
from gridcalc.values import FormulaError

Token = namedtuple("Token", "kind value")

_REFPAT = r"\$?[A-Za-z]{1,3}\$?[0-9]+"
_END = r"(?![A-Za-z0-9_.$(])"
_RANGE = re.compile("(%s):(%s)%s" % (_REFPAT, _REFPAT, _END))
_REFRE = re.compile(_REFPAT + _END)
_IDENT = re.compile(r"[A-Za-z_$][A-Za-z0-9_.$]*")
_NUM = re.compile(r"(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?")
_OPS2 = ("<=", ">=", "<>")
_OPS1 = "+-*/^&=<>%"


def tokenize(text):
    toks = []
    i, n = 0, len(text)
    while i < n:
        ch = text[i]
        if ch.isspace():
            i += 1
            continue
        if ch.isdigit() or (ch == "." and i + 1 < n and text[i + 1].isdigit()):
            m = _NUM.match(text, i)
            toks.append(Token("NUMBER", float(m.group())))
            i = m.end()
            continue
        if ch == '"':
            j, out = i + 1, []
            while True:
                if j >= n:
                    raise FormulaError("unterminated string at %d" % i)
                if text[j] == '"':
                    if j + 1 < n and text[j + 1] == '"':
                        out.append('"')
                        j += 2
                        continue
                    break
                out.append(text[j])
                j += 1
            toks.append(Token("STRING", "".join(out)))
            i = j + 1
            continue
        if ch.isalpha() or ch in "_$":
            m = _RANGE.match(text, i)
            if m:
                try:
                    value = normalize_ref(m.group(1)) + ":" + normalize_ref(m.group(2))
                except RefError:
                    raise FormulaError("bad range %r" % m.group()) from None
                toks.append(Token("RANGE", value))
                i = m.end()
                continue
            m = _IDENT.match(text, i)
            word, j = m.group(), m.end()
            if j < n and text[j] == "(":
                toks.append(Token("NAME", word.upper()))
            elif word.upper() in ("TRUE", "FALSE"):
                toks.append(Token("BOOL", word.upper() == "TRUE"))
            elif _REFRE.fullmatch(word) and int(re.sub(r"\D", "", word)) >= 1:
                toks.append(Token("REF", normalize_ref(word)))
            elif "$" in word:
                raise FormulaError("bad reference %r" % word)
            else:
                toks.append(Token("NAME", word.upper()))
            i = j
            continue
        if text.startswith(_OPS2, i):
            toks.append(Token("OP", text[i:i + 2]))
            i += 2
            continue
        if ch in _OPS1:
            toks.append(Token("OP", ch))
            i += 1
            continue
        if ch == "(":
            toks.append(Token("LPAREN", "("))
        elif ch == ")":
            toks.append(Token("RPAREN", ")"))
        elif ch == ",":
            toks.append(Token("COMMA", ","))
        else:
            raise FormulaError("unexpected character %r at %d" % (ch, i))
        i += 1
    toks.append(Token("EOF", None))
    return toks
