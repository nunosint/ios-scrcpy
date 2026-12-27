// Interface de crates/scx-tunnel (src/ffi.rs), la partie Rust du tunnel.
#pragma once
#include <stddef.h>
#include <stdint.h>

int32_t scx_tunnel_demarrer(const char *config, void (*sortie)(const uint8_t *, size_t), int32_t (*garder)(const char *));
void scx_tunnel_entrer(const uint8_t *paquet, size_t longueur);
void scx_tunnel_reseau_change(int32_t present);
void scx_tunnel_arreter(void);
