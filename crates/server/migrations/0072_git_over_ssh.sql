-- Programs in sandboxes can now connect without the proxy, so Git over SSH works too. New machines
-- allow it for the Git hosts on their list. Those that exist stay as they are, because their
-- administrators may have relied on the list.
ALTER TABLE machines ALTER COLUMN destinations SET DEFAULT ARRAY[
    'github.com', 'api.github.com', 'codeload.github.com', '*.githubusercontent.com',
    'gitlab.com', 'bitbucket.org', 'codeberg.org',
    'github.com:22', 'gitlab.com:22', 'bitbucket.org:22', 'codeberg.org:22',
    'registry.npmjs.org', 'registry.yarnpkg.com',
    'pypi.org', 'files.pythonhosted.org',
    'crates.io', 'index.crates.io', 'static.crates.io',
    'proxy.golang.org', 'sum.golang.org',
    'rubygems.org', 'index.rubygems.org',
    'repo.maven.apache.org', 'repo1.maven.org',
    'deb.debian.org', 'security.debian.org',
    'archive.ubuntu.com', 'security.ubuntu.com', 'ports.ubuntu.com',
    'dl-cdn.alpinelinux.org'
];
