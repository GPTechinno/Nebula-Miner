MEMORY {
    /* the control board's 16 MiB QSPI flash, less the 64 KiB at its end
       where the board keeps its diagnoses (src/flash.rs) */
    FLASH : ORIGIN = 0x10000000, LENGTH = 16320K
    /* SRAM0-7, striped */
    RAM : ORIGIN = 0x20000000, LENGTH = 512K
    /* SRAM8 and SRAM9, not striped */
    SRAM8 : ORIGIN = 0x20080000, LENGTH = 4K
    SRAM9 : ORIGIN = 0x20081000, LENGTH = 4K
}

SECTIONS {
    /* The boot ROM's IMAGE_DEF block, in the first 4 KiB of flash */
    .start_block : ALIGN(4)
    {
        __start_block_addr = .;
        KEEP(*(.start_block));
        KEEP(*(.boot_info));
    } > FLASH

} INSERT AFTER .vector_table;

/* .text starts after the boot info */
_stext = ALIGN(ADDR(.start_block) + SIZEOF(.start_block), ALIGNOF(.text));

SECTIONS {
    /* picotool's binary info entries */
    .bi_entries : ALIGN(4)
    {
        __bi_entries_start = .;
        KEEP(*(.bi_entries));
        . = ALIGN(4);
        __bi_entries_end = .;
    } > FLASH
} INSERT AFTER .text;

SECTIONS {
    /* The boot ROM's end block, after the whole program */
    .end_block : ALIGN(4)
    {
        __end_block_addr = .;
        KEEP(*(.end_block));
    } > FLASH

} INSERT AFTER .uninit;

PROVIDE(start_to_end = __end_block_addr - __start_block_addr);
PROVIDE(end_to_start = __start_block_addr - __end_block_addr);
