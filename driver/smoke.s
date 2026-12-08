; smoke.s — Phase 0 smoke test: a hand-assembled 4-bar loop.
;
; Links after driver.o so the song table lands at song_table. E minor,
; 200 BPM at 16th-note rows (900/200 = 4.5 frames per row = $0480).
; Order: A A B A. Exercises every channel, the envelope loop/release
; path, DUTY, RETRIG, VIBRATO, ARP, SLIDE, and both DPCM samples.

.import driver_init, driver_play

.segment "HEADER"
    .byte "NESM", $1A
    .byte 1                 ; version
    .byte 1                 ; songs
    .byte 1                 ; first song
    .word $8000             ; load
    .word driver_init
    .word driver_play
    .byte "viper driver smoke test"
    .res  32 - 23
    .byte "viper"
    .res  32 - 5
    .byte "MIT"
    .res  32 - 3
    .word $411A             ; NTSC frame period (us)
    .byte 0,0,0,0,0,0,0,0   ; no bankswitching
    .word $4E20             ; PAL period
    .byte 0                 ; NTSC
    .byte 0                 ; no expansion
    .byte 0,0,0,0

.segment "DPCM"
dmc_kick:  .incbin "samples/kick.dmc"
.align 64
dmc_snare: .incbin "samples/snare.dmc"

.code
; ---- song table (this label is `song_table` in the driver) ----
    .word song0

song0:
    .byte $80, $04          ; speed 4.5 frames/row
    .byte 16                ; rows per pattern
    .byte 4                 ; order length
    .byte 0                 ; loop to order 0
    .word instruments
    .word dpcm_samples
    ; order: A A B A
    .word patA_pu1, patA_pu2, patA_tri, patA_noi, patA_dpcm
    .word patA_pu1, patA_pu2, patA_tri, patA_noi, patA_dpcm
    .word patB_pu1, patB_pu2, patB_tri, patB_noi, patB_dpcm
    .word patA_pu1, patA_pu2, patA_tri, patA_noi, patA_dpcm

; instrument entries: duty ($FF = keep), env lo, env hi, pad
instruments:
    .byte 1, <env_lead,  >env_lead,  0   ; 00 lead, 25% duty
    .byte 2, <env_harm,  >env_harm,  0   ; 01 harmony, 50%
    .byte $FF, <env_bass, >env_bass, 0   ; 02 bass (TRI)
    .byte 0, <env_hat,   >env_hat,   0   ; 03 hat (NOI)

; envelopes: len, loop, release, values...
env_lead:  .byte 6, 3, 4, 15, 13, 12, 12, 6, 0
env_harm:  .byte 5, 3, 4, 12, 10, 9, 9, 0
env_bass:  .byte 2, 1, $FF, 15, 15
env_hat:   .byte 4, $FF, $FF, 12, 6, 3, 0

; DPCM table: $4010 (rate), $4012 (addr/64), $4013 (len/16), pad
dpcm_samples:
    .byte $0F, <(dmc_kick  >> 6), <(kick_len  >> 4), 0
    .byte $0F, <(dmc_snare >> 6), <(snare_len >> 4), 0
kick_len  = dmc_snare - dmc_kick        ; padded to next 64-byte boundary
snare_len = 465

; note index = MIDI - 24. E-4 = MIDI 64 -> 40. TRI adds 12.
.macro N midi
    .byte (midi) - 24
.endmacro
.macro NT midi              ; triangle: an octave up in the table
    .byte (midi) - 24 + 12
.endmacro
.macro ROW skip
    .byte $80 | (skip)
.endmacro
OFF   = $60
VOL   = $61
DUTY  = $62
INSTR = $63
RETRIG= $64
SLIDE = $65
VIB   = $66
ARP   = $67

; ---- pattern A: tremolo lead over E pedal, blast beat ----
patA_pu1:
    .byte INSTR, 0
    N 64
    ROW 0
    N 64
    ROW 0
    N 66
    ROW 0
    N 66
    ROW 0
    N 67
    ROW 0
    N 67
    ROW 0
    N 69
    ROW 0
    N 69
    ROW 0
    N 71
    ROW 0
    N 71
    ROW 0
    N 72
    ROW 0
    N 72
    ROW 0
    N 71
    ROW 0
    N 71
    ROW 0
    N 69
    ROW 0
    N 69
    ROW 0
patA_pu2:
    .byte INSTR, 1
    N 60
    ROW 1
    N 62
    ROW 1
    N 64
    ROW 1
    N 65
    ROW 1
    N 67
    ROW 1
    N 69
    ROW 1
    N 67
    ROW 1
    N 65
    ROW 1
patA_tri:
    .byte INSTR, 2
    NT 40
    ROW 0
    NT 52
    ROW 0
    NT 40
    ROW 0
    NT 52
    ROW 0
    NT 40
    ROW 0
    NT 52
    ROW 0
    NT 40
    ROW 0
    NT 52
    ROW 0
    NT 40
    ROW 0
    NT 52
    ROW 0
    NT 40
    ROW 0
    NT 52
    ROW 0
    NT 40
    ROW 0
    NT 52
    ROW 0
    NT 40
    ROW 0
    NT 52
    ROW 0
patA_noi:
    .byte INSTR, 3
    .byte 3                 ; noise period index 3 (bright)
    ROW 1
    .byte 3
    ROW 1
    .byte 3
    ROW 1
    .byte 3
    ROW 1
    .byte 3
    ROW 1
    .byte 3
    ROW 1
    .byte 3
    ROW 1
    .byte 3
    ROW 1
patA_dpcm:
    .byte 0                 ; kick
    ROW 1
    .byte 1                 ; snare
    ROW 1
    .byte 0
    ROW 1
    .byte 1
    ROW 1
    .byte 0
    ROW 1
    .byte 1
    ROW 1
    .byte 0
    ROW 1
    .byte 1
    ROW 1

; ---- pattern B: slide + vibrato lead, arp harmony, half-time drums ----
patB_pu1:
    .byte INSTR, 0, DUTY, 2, VIB, $63
    N 64
    ROW 3
    .byte SLIDE, 6
    N 71
    ROW 3
    N 69
    ROW 3
    .byte SLIDE, 0, VIB, 0, RETRIG, 2
    N 67
    ROW 2
    .byte RETRIG, 0
    OFF_BYTE = OFF
    .byte OFF_BYTE
    ROW 0
patB_pu2:
    .byte INSTR, 1, ARP, $37
    N 52
    ROW 7
    .byte ARP, 0
    N 55
    ROW 7
patB_tri:
    .byte INSTR, 2
    NT 40
    ROW 7
    NT 43
    ROW 3
    NT 45
    ROW 3
patB_noi:
    .byte INSTR, 3
    .byte 1
    ROW 3
    .byte 1
    ROW 3
    .byte 1
    ROW 3
    .byte 1
    ROW 3
patB_dpcm:
    .byte 0
    ROW 3
    .byte 1
    ROW 3
    .byte 0
    ROW 3
    .byte 1
    ROW 3
