package main

// #include <stddef.h>
import "C"

import (
	"unsafe"

	"github.com/skip2/go-qrcode"
)

// DeskQR draws the pairing string into an existing RGBA buffer. The code
// never touches disk, the GPU shader cache or a network image service.
//
//export DeskQR
func DeskQR(code *C.char, dst *C.uchar, capacity C.size_t) C.int {
	if code == nil || dst == nil || capacity < pairingBytes {
		return 0
	}
	buf := unsafe.Slice((*byte)(unsafe.Pointer(dst)), pairingBytes)
	if pairingImage(C.GoString(code), buf) {
		return 1
	}
	return 0
}

const side = 320
const pairingBytes = side * side * 4

func pairingImage(code string, buf []byte) bool {
	if len(code) == 0 || len(code) > 2048 || len(buf) < pairingBytes {
		return false
	}
	qr, err := qrcode.New(code, qrcode.Medium)
	if err != nil {
		return false
	}
	cells := qr.Bitmap() // includes four blank modules on each side
	if len(cells) == 0 || len(cells) > side {
		return false
	}
	scale := side / len(cells)
	origin := (side - scale*len(cells)) / 2
	for i := range buf[:pairingBytes] {
		buf[i] = 255
	}
	for y, row := range cells {
		for x, black := range row {
			if !black {
				continue
			}
			for dy := 0; dy < scale; dy++ {
				i := 4 * ((origin+y*scale+dy)*side + origin + x*scale)
				for dx := 0; dx < scale; dx++ {
					buf[i], buf[i+1], buf[i+2] = 0, 0, 0
					i += 4
				}
			}
		}
	}
	return true
}
