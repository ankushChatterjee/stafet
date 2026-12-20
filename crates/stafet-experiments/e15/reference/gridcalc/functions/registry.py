"""The function registry.

Every built-in function is a plain Python callable registered under its
upper-case name:

    from gridcalc.functions.registry import register

    @register("SUM")
    def SUM(*args):
        ...

The evaluator looks a call's name up in REGISTRY. A function module only
registers its functions when it is imported, so every function module must
be imported in gridcalc/functions/__init__.py.
"""

REGISTRY = {}


def register(name):
    """Decorator: register the function under NAME (upper-cased) and return
    it unchanged. Registering a name twice replaces the earlier function."""
    def deco(fn):
        REGISTRY[name.upper()] = fn
        return fn
    return deco
