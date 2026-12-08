; viper's 6502 sound driver (ABI v3)
;
; A 60 Hz pattern player for the 2A03. Five channels (PU1 PU2 TRI NOI DPCM),
; one global row clock, per-channel bytecode streams. See ABI.md for the
; data formats viper's emitter produces for this driver.
;
; Entry points (exported through driver.sym):
;   driver_init   A = song index. Loads the song header, resets APU.
;   driver_play   Call once per NTSC frame.
;   song_table    Word pointers to song headers. The emitter appends the
;                 table and all song data here, immediately after the code.
;
; Memory: zero page $E0-$FF, RAM $0300-$03FF. Nothing else is touched.

.export driver_init, driver_play, song_table
.export period_table_lo, period_table_hi

DRIVER_ABI_VERSION = 3
.export DRIVER_ABI_VERSION

NUM_CH   = 5
CH_PU1   = 0
CH_PU2   = 1
CH_TRI   = 2
CH_NOI   = 3
CH_DPCM  = 4

; Opcodes
OP_OFF        = $60
OP_VOL        = $61
OP_DUTY       = $62
OP_INSTR      = $63
OP_RETRIG     = $64
OP_SLIDE      = $65
OP_VIBRATO    = $66
OP_ARP        = $67
OP_ENV_RESET  = $68
OP_SPEED      = $69   ; + 2 bytes: new 8.8 frames-per-row
OP_ROW_END    = $80   ; | skip count (0..63)

; ch_flags bits
F_TRIG   = $01   ; (re)trigger this frame: reset phase / write period hi
F_SLIDE  = $02   ; portamento in progress
F_STOP   = $04   ; DPCM: stop sample this frame
; ch_env_flags bits
E_REL    = $01   ; release segment entered
E_GATE   = $80   ; note is on

; ---------------------------------------------------------------- zero page
.zeropage
song_ptr:     .res 2
instr_ptr:    .res 2
dpcm_ptr:     .res 2
order_ptr:    .res 2
speed:        .res 2      ; 8.8 frames per row: lo = fraction, hi = integer
rows_per_pat: .res 1
order_len:    .res 2
loop_pos:     .res 2
row_cnt:      .res 2      ; 8.8 countdown to the next row
row:          .res 1
order_pos:    .res 2
ptr:          .res 2
env_ptr:      .res 2
tmp:          .res 4
per:          .res 2      ; output period being assembled
vol_out:      .res 1

; ---------------------------------------------------------------- channel RAM
.bss
ch_ptr_lo:    .res NUM_CH
ch_ptr_hi:    .res NUM_CH
ch_skip:      .res NUM_CH
ch_note:      .res NUM_CH
ch_instr:     .res NUM_CH
ch_duty:      .res NUM_CH
ch_vol:       .res NUM_CH
ch_env_lo:    .res NUM_CH
ch_env_hi:    .res NUM_CH
ch_env_idx:   .res NUM_CH
ch_env_flags: .res NUM_CH
ch_env_val:   .res NUM_CH
ch_retrig:    .res NUM_CH
ch_retrig_cnt:.res NUM_CH
ch_vib:       .res NUM_CH   ; depth<<4 | rate
ch_vib_phase: .res NUM_CH
ch_arp:       .res NUM_CH   ; x<<4 | y
ch_arp_idx:   .res NUM_CH
ch_slide:     .res NUM_CH
ch_per_lo:    .res NUM_CH
ch_per_hi:    .res NUM_CH
ch_last_hi:   .res NUM_CH   ; last value written to $4003/$4007/$400B
ch_flags:     .res NUM_CH
ch_end:


; ---------------------------------------------------------------- code
.code


; ---- init ------------------------------------------------------------------
driver_init:
    asl a
    tay
    lda song_table,y
    sta song_ptr
    lda song_table+1,y
    sta song_ptr+1

    ; song header
    ldy #0
    lda (song_ptr),y
    sta speed
    iny
    lda (song_ptr),y
    sta speed+1
    iny
    lda (song_ptr),y
    sta rows_per_pat
    iny
    lda (song_ptr),y
    sta order_len
    iny
    lda (song_ptr),y
    sta order_len+1
    iny
    lda (song_ptr),y
    sta loop_pos
    iny
    lda (song_ptr),y
    sta loop_pos+1
    iny
    lda (song_ptr),y
    sta instr_ptr
    iny
    lda (song_ptr),y
    sta instr_ptr+1
    iny
    lda (song_ptr),y
    sta dpcm_ptr
    iny
    lda (song_ptr),y
    sta dpcm_ptr+1
    ; order list starts at header + 11
    clc
    lda song_ptr
    adc #11
    sta order_ptr
    lda song_ptr+1
    adc #0
    sta order_ptr+1

    ; clear channel state
    ldx #0
    txa
@clr:
    sta ch_ptr_lo,x
    inx
    cpx #(ch_end - ch_ptr_lo)
    bne @clr
    ldx #NUM_CH-1
@dflt:
    lda #15
    sta ch_vol,x
    lda #$FF
    sta ch_last_hi,x
    dex
    bpl @dflt

    lda #0
    sta row_cnt
    sta row_cnt+1
    sta row
    sta order_pos
    sta order_pos+1

    ; APU
    lda #$0F
    sta $4015
    lda #$08
    sta $4001
    sta $4005
    lda #$40
    sta $4017
    lda #$30
    sta $4000
    sta $4004
    sta $400C
    lda #$00
    sta $4008
    sta $4011

    jmp load_order

; Point every channel at the current order entry's streams.
load_order:
    ; ptr = order_ptr + order_pos * 10, in 16 bits: an order list longer
    ; than 25 entries overflows a byte (that bug held one note for the
    ; second half of every song).
    lda order_pos
    sta tmp
    lda order_pos+1
    sta tmp+1
    asl tmp
    rol tmp+1       ; tmp16 = pos*2
    lda tmp
    sta tmp+2
    lda tmp+1
    sta tmp+3       ; tmp+2/3 = pos*2
    asl tmp
    rol tmp+1
    asl tmp
    rol tmp+1       ; tmp16 = pos*8
    clc
    lda tmp
    adc tmp+2
    sta tmp
    lda tmp+1
    adc tmp+3
    sta tmp+1       ; tmp16 = pos*10
    clc
    lda order_ptr
    adc tmp
    sta ptr
    lda order_ptr+1
    adc tmp+1
    sta ptr+1
    ldy #0
    ldx #0
@lp:
    lda (ptr),y
    sta ch_ptr_lo,x
    iny
    lda (ptr),y
    sta ch_ptr_hi,x
    iny
    lda #0
    sta ch_skip,x
    inx
    cpx #NUM_CH
    bne @lp
    rts

; ---- play ------------------------------------------------------------------
driver_play:
    lda row_cnt+1
    bne @norow
    jsr process_row
    clc
    lda row_cnt
    adc speed
    sta row_cnt
    lda row_cnt+1
    adc speed+1
    sta row_cnt+1
@norow:
    dec row_cnt+1
    ldx #0
@upd:
    jsr update_channel
    inx
    cpx #NUM_CH
    bne @upd
    rts

; Fetch the next stream byte into A, advancing ptr. Preserves X.
fetch:
    ldy #0
    lda (ptr),y
    inc ptr
    bne :+
    inc ptr+1
:   ora #0                  ; N/Z from the fetched byte, not from inc
    rts

; ---- row processing --------------------------------------------------------
process_row:
    ldx #0
@ch:
    lda ch_skip,x
    beq @read
    dec ch_skip,x
    jmp @next
@read:
    lda ch_ptr_lo,x
    sta ptr
    lda ch_ptr_hi,x
    sta ptr+1
@loop:
    jsr fetch
    bpl :+
    jmp @rowend
:   cmp #OP_OFF
    bcs :+
    jmp @note
:   bne :+
    jmp @off
:   cmp #OP_ENV_RESET
    beq @envreset
    cmp #OP_SPEED
    beq @setspeed
    ; $61..$67 carry one parameter byte
    pha
    jsr fetch
    sta tmp
    pla
    cmp #OP_VOL
    bne :+
    lda tmp
    sta ch_vol,x
    jmp @loop
:   cmp #OP_DUTY
    bne :+
    lda tmp
    sta ch_duty,x
    jmp @loop
:   cmp #OP_INSTR
    bne :+
    jsr set_instr
    jmp @loop
:   cmp #OP_RETRIG
    bne :+
    lda tmp
    sta ch_retrig,x
    sta ch_retrig_cnt,x
    jmp @loop
:   cmp #OP_SLIDE
    bne :+
    lda tmp
    sta ch_slide,x
    jmp @loop
:   cmp #OP_VIBRATO
    bne :+
    lda tmp
    sta ch_vib,x
    jmp @loop
:   ; OP_ARP (and anything unknown in $61..$67 falls through as ARP)
    lda tmp
    sta ch_arp,x
    lda #0
    sta ch_arp_idx,x
    jmp @loop

@setspeed:
    ; mid-song tempo change: two bytes, 8.8 frames per row. The pending
    ; row countdown keeps its fraction, so the change lands on this row.
    jsr fetch
    sta speed
    jsr fetch
    sta speed+1
    jmp @loop

@envreset:
    lda #0
    sta ch_env_idx,x
    lda ch_env_flags,x
    and #<~E_REL
    sta ch_env_flags,x
    jmp @loop

@off:
    lda ch_env_flags,x
    and #E_GATE
    bne :+
    jmp @loop               ; already off
:   lda ch_env_flags,x
    and #E_REL
    beq :+
    jmp @loop               ; already released: replaying the release would blip
:
    cpx #CH_DPCM
    bne :+
    lda ch_flags,x
    ora #F_STOP
    sta ch_flags,x
    jmp @gate_off
:   ; envelope release segment?
    lda ch_env_lo,x
    ora ch_env_hi,x
    beq @gate_off
    lda ch_env_lo,x
    sta env_ptr
    lda ch_env_hi,x
    sta env_ptr+1
    ldy #2
    lda (env_ptr),y
    cmp #$FF
    beq @gate_off
    sta ch_env_idx,x
    lda ch_env_flags,x
    ora #E_REL
    sta ch_env_flags,x
    jmp @loop
@gate_off:
    lda #0
    sta ch_env_flags,x
    jmp @loop

@note:
    ; legato slide: gate already on, slide speed set, pitched channel
    tay
    cpx #CH_TRI+1
    bcs @hardnote           ; NOI / DPCM never slide
    lda ch_slide,x
    beq @hardnote
    lda ch_env_flags,x
    and #E_GATE
    beq @hardnote
    tya
    sta ch_note,x
    lda ch_flags,x
    ora #F_SLIDE
    sta ch_flags,x
    jmp @loop
@hardnote:
    tya
    sta ch_note,x
    lda #0
    sta ch_env_idx,x
    sta ch_arp_idx,x
    sta ch_vib_phase,x
    lda #E_GATE
    sta ch_env_flags,x
    lda ch_retrig,x
    sta ch_retrig_cnt,x
    lda ch_flags,x
    and #<~F_SLIDE
    ora #F_TRIG
    sta ch_flags,x
    ; snap period so slides start from the new note
    cpx #CH_TRI+1
    bcc :+
    jmp @loop
:   ldy ch_note,x
    lda period_table_lo,y
    sta ch_per_lo,x
    lda period_table_hi,y
    sta ch_per_hi,x
    jmp @loop

@rowend:
    and #$3F
    sta ch_skip,x
    lda ptr
    sta ch_ptr_lo,x
    lda ptr+1
    sta ch_ptr_hi,x
@next:
    inx
    cpx #NUM_CH
    beq :+
    jmp @ch
:   ; advance row / order
    inc row
    lda row
    cmp rows_per_pat
    bne @done
    lda #0
    sta row
    inc order_pos
    bne :+
    inc order_pos+1
:   lda order_pos
    cmp order_len
    bne @notend
    lda order_pos+1
    cmp order_len+1
    bne @notend
    lda loop_pos
    sta order_pos
    lda loop_pos+1
    sta order_pos+1
    ; song loop: forget the last period-hi writes and drop the row clock's
    ; fractional remainder so every pass is state-identical to the first
    ; (keeps renders loop-detectable; drift is < 1 frame per loop)
    lda #0
    sta row_cnt
    ldx #NUM_CH-1
    lda #$FF
:   sta ch_last_hi,x
    dex
    bpl :-
    jmp load_order
@notend:
    ldx #NUM_CH-1
    lda #$FF
:   sta ch_last_hi,x
    dex
    bpl :-
    jmp load_order
@done:
    rts

; tmp = instrument index. Entry: duty, env lo, env hi, pad.
set_instr:
    lda tmp
    sta ch_instr,x
    asl a
    asl a
    tay
    lda (instr_ptr),y
    cmp #$FF
    beq :+
    sta ch_duty,x
:   iny
    lda (instr_ptr),y
    sta ch_env_lo,x
    iny
    lda (instr_ptr),y
    sta ch_env_hi,x
    rts

; ---- per-frame channel update ---------------------------------------------
update_channel:
    ; --- envelope ---
    lda ch_env_flags,x
    and #E_GATE
    bne @gated
    lda #0
    sta ch_env_val,x
    jmp @env_done
@gated:
    lda ch_env_lo,x
    sta env_ptr
    ora ch_env_hi,x
    bne @has_env
    lda #15
    sta ch_env_val,x
    jmp @env_done
@has_env:
    lda ch_env_hi,x
    sta env_ptr+1
    ldy #0
    lda (env_ptr),y         ; len
    sta tmp
    lda ch_env_idx,x
    clc
    adc #3
    tay
    lda (env_ptr),y
    sta ch_env_val,x
    ; Advance, but a held note must not walk into the release segment:
    ; while the key is down the sustain loops between loop and release.
    lda ch_env_flags,x
    and #E_REL
    bne @limit_len          ; released: run to the end and hold
    ldy #2
    lda (env_ptr),y         ; release point
    cmp #$FF
    bne @have_limit         ; no release segment: the whole array sustains
@limit_len:
    lda tmp                 ; len
@have_limit:
    sta tmp+1
    lda ch_env_idx,x
    clc
    adc #1
    cmp tmp+1
    bcc @env_store
    ; at the limit: loop back while held, hold the last value once released
    lda ch_env_flags,x
    and #E_REL
    bne @env_hold
    ldy #1
    lda (env_ptr),y         ; loop point
    cmp #$FF
    bne @env_store
@env_hold:
    lda ch_env_idx,x
@env_store:
    sta ch_env_idx,x
@env_done:

    ; --- retrigger ---
    lda ch_retrig,x
    beq @no_retrig
    lda ch_env_flags,x
    and #E_GATE
    beq @no_retrig
    dec ch_retrig_cnt,x
    bne @no_retrig
    lda ch_retrig,x
    sta ch_retrig_cnt,x
    lda #0
    sta ch_env_idx,x
    lda ch_env_flags,x
    and #<~E_REL
    sta ch_env_flags,x
    lda ch_flags,x
    ora #F_TRIG
    sta ch_flags,x
@no_retrig:

    ; --- output volume = env * vol / 16 (min 1 when both nonzero) ---
    lda ch_env_val,x
    beq @vol_zero
    ldy ch_vol,x
    beq @vol_zero
    jsr mul8                ; A:tmp+1 = env*vol (hi:lo)
    lda tmp+1
    lsr a
    lsr a
    lsr a
    lsr a
    bne :+
    lda #1
:   sta vol_out
    jmp @vol_done
@vol_zero:
    lda #0
    sta vol_out
@vol_done:

    cpx #CH_DPCM
    bne :+
    jmp dpcm_update
:   cpx #CH_NOI
    bne :+
    jmp noise_update
:
    ; --- pitch: arpeggio ---
    lda ch_note,x
    ldy ch_arp,x
    beq @arp_done
    lda ch_flags,x
    and #F_SLIDE
    bne @arp_skip           ; no arp while sliding
    lda ch_arp_idx,x
    beq @arp_root
    cmp #1
    beq @arp_x
    tya
    and #$0F
    jmp @arp_add
@arp_x:
    tya
    lsr a
    lsr a
    lsr a
    lsr a
@arp_add:
    clc
    adc ch_note,x
    cmp #96
    bcc :+
    lda #95
:   sta tmp+2
    lda ch_arp_idx,x
    clc
    adc #1
    cmp #3
    bcc :+
    lda #0
:   sta ch_arp_idx,x
    lda tmp+2
    jmp @arp_done
@arp_root:
    lda #1
    sta ch_arp_idx,x
@arp_skip:
    lda ch_note,x
@arp_done:
    tay                     ; Y = effective note

    ; --- period: slide or snap ---
    lda ch_flags,x
    and #F_SLIDE
    beq @snap
    jsr slide_step
    jmp @period_set
@snap:
    lda period_table_lo,y
    sta ch_per_lo,x
    lda period_table_hi,y
    sta ch_per_hi,x
@period_set:
    lda ch_per_lo,x
    sta per
    lda ch_per_hi,x
    sta per+1

    ; --- vibrato ---
    lda ch_vib,x
    beq @vib_done
    and #$0F
    asl a
    asl a
    clc
    adc ch_vib_phase,x
    sta ch_vib_phase,x
    lsr a
    lsr a
    lsr a
    lsr a
    tay
    lda vib_table,y
    pha                     ; signed sine: mul8 overwrites tmp+2, so keep it here
    bpl :+
    eor #$FF
    clc
    adc #1
:   ldy ch_vib,x
    pha
    tya
    lsr a
    lsr a
    lsr a
    lsr a
    tay                     ; Y = depth
    pla
    jsr mul8
    lda tmp+1
    lsr a
    lsr a
    lsr a
    lsr a                   ; |delta|
    sta tmp+3
    pla                     ; signed sine
    bmi @vib_neg
    lda tmp+3
    clc
    adc per
    sta per
    bcc @vib_done
    inc per+1
    jmp @vib_done
@vib_neg:
    lda per
    sec
    sbc tmp+3
    sta per
    bcs @vib_done
    dec per+1
@vib_done:
    lda per+1
    and #$07
    sta per+1

    ; --- register writes ---
    cpx #CH_TRI
    beq @tri
    ; pulse: Y = 0 or 4
    txa
    asl a
    asl a
    tay
    lda ch_duty,x
    lsr a
    ror a
    ror a                   ; duty -> bits 6-7
    and #$C0
    ora #$30
    ora vol_out
    sta $4000,y
    lda per
    sta $4002,y
    lda per+1
    ora #$08
    jsr write_hi
    lda #0
    sta ch_flags,x
    rts
@tri:
    lda vol_out
    beq :+
    lda #$FF
:   sta $4008
    lda per
    sta $400A
    lda per+1
    ora #$08
    ldy #8
    jsr write_hi
    lda #0
    sta ch_flags,x
    rts

; A = period hi byte, Y = register offset. Writes $4003,y only on trigger
; or when the value changed (rewriting resets the pulse phase).
write_hi:
    sta tmp+2
    lda ch_flags,x
    and #F_TRIG
    bne @w
    lda tmp+2
    cmp ch_last_hi,x
    beq @skip
@w:
    lda tmp+2
    sta $4003,y
    sta ch_last_hi,x
@skip:
    rts

; Move ch_per toward period_table[ch_note] by ch_slide units. Clears
; F_SLIDE on arrival. Y = note.
slide_step:
    ldy ch_note,x
    lda period_table_lo,y
    sta tmp+2
    lda period_table_hi,y
    sta tmp+3
    ; compare current to target
    lda ch_per_hi,x
    cmp tmp+3
    bne :+
    lda ch_per_lo,x
    cmp tmp+2
    beq @arrive
:   bcc @up                 ; current < target: add
    ; current > target: subtract
    lda ch_per_lo,x
    sec
    sbc ch_slide,x
    sta ch_per_lo,x
    lda ch_per_hi,x
    sbc #0
    sta ch_per_hi,x
    ; overshoot?
    cmp tmp+3
    bcc @arrive
    bne @done
    lda ch_per_lo,x
    cmp tmp+2
    bcc @arrive
    rts
@up:
    lda ch_per_lo,x
    clc
    adc ch_slide,x
    sta ch_per_lo,x
    lda ch_per_hi,x
    adc #0
    sta ch_per_hi,x
    cmp tmp+3
    bcc @done
    bne @arrive
    lda ch_per_lo,x
    cmp tmp+2
    bcc @done
@arrive:
    lda tmp+2
    sta ch_per_lo,x
    lda tmp+3
    sta ch_per_hi,x
    lda ch_flags,x
    and #<~F_SLIDE
    sta ch_flags,x
@done:
    rts

noise_update:
    lda #$30
    ora vol_out
    sta $400C
    lda ch_duty,x
    lsr a
    ror a                   ; bit0 -> bit7
    and #$80
    sta tmp+2
    lda ch_note,x
    and #$0F
    ora tmp+2
    sta $400E
    lda ch_flags,x
    and #F_TRIG
    beq :+
    lda #$08
    sta $400F
:   lda #0
    sta ch_flags,x
    rts

dpcm_update:
    lda ch_flags,x
    and #F_TRIG
    beq @no_trig
    lda ch_note,x
    asl a
    asl a
    tay
    lda (dpcm_ptr),y
    sta $4010
    iny
    lda (dpcm_ptr),y
    sta $4012
    iny
    lda (dpcm_ptr),y
    sta $4013
    lda #$0F
    sta $4015
    lda #$1F
    sta $4015
    jmp @clr
@no_trig:
    lda ch_flags,x
    and #F_STOP
    beq @clr
    lda #$0F
    sta $4015
@clr:
    lda #0
    sta ch_flags,x
    rts

; A * Y -> A (hi), tmp+1 (lo). Clobbers tmp+2, tmp+3.
mul8:
    sta tmp+2
    sty tmp+3
    lda #0
    sta tmp+1
    ldy #8
@l: lsr tmp+3
    bcc :+
    clc
    adc tmp+2
:   ror a
    ror tmp+1
    dey
    bne @l
    rts

.include "period_table.inc"

; The emitter appends the song table and all song data here.
song_table:
