#ifndef UD_AWAKE_H
#define UD_AWAKE_H
/* Keeps an NVIDIA GPU from clocking down while it encodes (Linux); see ud_awake.c. */
typedef struct UdAwake UdAwake;
UdAwake *ud_awake_open(void);     /* NULL: not possible, the encoder works all the same */
void ud_awake_kick(UdAwake *a);   /* once per encoded frame; does not wait */
void ud_awake_close(UdAwake *a);
#endif
