"""Wire constants for Studio's canonical ordered binary STL."""

from struct import Struct

STL_HEADER = b"Vocs 3D Studio ordered binary STL; Z-up millimetres".ljust(80, b"\0")
STL_FACE_RECORD = Struct('<12fH')
STL_PREFIX_BYTES = len(STL_HEADER) + 4
