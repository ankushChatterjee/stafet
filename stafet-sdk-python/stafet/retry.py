"""Exponential backoff with full jitter, as in stafet-client."""

from __future__ import annotations

import random
from dataclasses import dataclass


@dataclass
class Retry:
    #: Tries in all, the first included. 1 turns retries off.
    attempts: int = 5
    base: float = 0.2
    max_delay: float = 10.0
    #: The longest ``Retry-After`` honoured; a longer one ends the retries.
    max_retry_after: float = 60.0

    def delay(self, n: int) -> float:
        """The wait before retry ``n`` (1 for the first)."""
        cap = min(self.base * 2 ** min(max(n - 1, 0), 16), self.max_delay)
        return random.uniform(cap / 2, cap)
