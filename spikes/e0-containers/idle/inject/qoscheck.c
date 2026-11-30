// qoscheck: prints the QoS class of its main thread and of a thread it creates (0x21 = user-interactive, 0x15 =
// default). Run with DYLD_INSERT_LIBRARIES=idleinject.dylib IDLE_PROC=qoscheck IDLE_QOS=ui to see the dylib work.
#include <pthread.h>
#include <pthread/qos.h>
#include <stdio.h>
static void *t(void *a) { (void)a; printf("created thread qos 0x%x\n", qos_class_self()); return NULL; }
int main(void) { printf("main thread qos 0x%x\n", qos_class_self()); pthread_t x; pthread_create(&x, NULL, t, NULL); pthread_join(x, NULL); return 0; }
