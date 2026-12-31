# Git LFS: the checkout left pointer files; here they become the real ones. The endpoint wants HTTP Basic (the "token" scheme git itself accepts is refused with 401), and its batch answer carries a credential for the downloads: a credential helper supplies Basic exactly once (a fixed extra header would be sent twice and the forge answers 400).
if git show HEAD:.gitattributes 2>/dev/null | grep -q 'filter=lfs'; then
  # `lfs install --local` makes `lfs pull` check the files out.
  git lfs install --local --skip-smudge
  # The store the jobs of a machine share: what lies there is not downloaded again. Several accounts write to it, so what is added stays writable for their group.
  [ -z "${CCID_LFS_STORAGE:-}" ] || git config lfs.storage "$CCID_LFS_STORAGE"
  lfs_pull() { ( [ -z "${CCID_LFS_STORAGE:-}" ] || umask 002; git -c 'credential.helper=!f() { echo username=x-access-token; echo "password=$CCID_FORGE_TOKEN"; }; f' lfs pull origin ); }
  # A runner's local copy of a repository, where its git configuration routes a fetch to, holds no LFS files: what the store lacks comes from the forge itself.
  lfs_pull || { echo "the runner's routing serves no LFS files, fetching from the forge" >&2; GIT_CONFIG_SYSTEM=/dev/null GIT_CONFIG_COUNT=0 lfs_pull; }
  # git-lfs compares only the size of a file it finds in the store. Other jobs write there, so the content is held against its hash.
  [ -z "${CCID_LFS_STORAGE:-}" ] || git lfs fsck --objects
fi
