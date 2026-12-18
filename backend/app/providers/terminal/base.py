from __future__ import annotations

from abc import ABC, abstractmethod
from pathlib import Path


class TerminalProvider(ABC):
    @abstractmethod
    def start(self, cwd: str, rows: int, cols: int, shell: str | None = None) -> None:
        raise NotImplementedError

    @abstractmethod
    def write(self, data: str) -> None:
        raise NotImplementedError

    def write_control(self, data: str) -> None:
        self.write(data)

    def queue_cwd(self, path: str, request_id: int) -> bool:
        """Queue a directory change without injecting bytes into the terminal."""
        return False

    def cancel_cwd(self, request_id: int) -> bool:
        """Cancel a still-unclaimed directory request, if it matches."""
        return False

    @abstractmethod
    def read(self, size: int = 4096) -> str:
        raise NotImplementedError

    @abstractmethod
    def resize(self, rows: int, cols: int) -> None:
        raise NotImplementedError

    @abstractmethod
    def terminate(self) -> None:
        raise NotImplementedError

    @abstractmethod
    def is_alive(self) -> bool:
        raise NotImplementedError

    @property
    @abstractmethod
    def shell(self) -> str:
        raise NotImplementedError

    def resolve_transfer_ack_path(self, raw_path: str) -> Path | None:
        return None

    def exit_code(self) -> int | None:
        return None
