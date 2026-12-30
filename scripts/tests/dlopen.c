// Usado pelo bundle.sh: abre a biblioteca de argv[1] pelo inode, como o kage-core faz no bundle, e
// diz se o macOS deixou. Assinado com e sem o entitlement, prova o que ele muda.
#include <dlfcn.h>
#include <stdio.h>
#include <sys/stat.h>

int main(int argc, char **argv) {
  struct stat file;
  char path[64];
  if (argc != 2 || lstat(argv[1], &file) != 0) return 2;
  snprintf(path, sizeof path, "/.vol/%d/%llu", file.st_dev, (unsigned long long)file.st_ino);
  void *library = dlopen(path, RTLD_LAZY | RTLD_LOCAL);
  if (library == NULL) {
    puts(dlerror());
    return 1;
  }
  puts(dlsym(library, "OrtGetApiBase") != NULL ? "carregou" : "sem OrtGetApiBase");
  return 0;
}
