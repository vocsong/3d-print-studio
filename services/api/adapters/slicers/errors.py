"""Failures at the local slicing boundary."""


class SliceError(Exception):
    def __init__(self, code: str, message: str, *, diagnostics: dict | None = None):
        super().__init__(message)
        self.code = code
        self.diagnostics = diagnostics or {}
