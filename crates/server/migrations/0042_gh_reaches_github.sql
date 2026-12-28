-- `gh` needs api.github.com for nearly everything, and `git` github.com. New machines allow both.
ALTER TABLE machines ALTER COLUMN destinations SET DEFAULT ARRAY[
    'github.com', 'api.github.com', 'codeload.github.com', '*.githubusercontent.com',
    'gitlab.com', 'bitbucket.org', 'codeberg.org',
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

-- So do those that still have exactly the list from before, in any order, because saving sorts
-- it. An administrator chose every other list, so those stay as they are.
WITH before AS (
    SELECT ARRAY[
        'github.com', 'codeload.github.com', '*.githubusercontent.com',
        'gitlab.com', 'bitbucket.org', 'codeberg.org',
        'registry.npmjs.org', 'registry.yarnpkg.com',
        'pypi.org', 'files.pythonhosted.org',
        'crates.io', 'index.crates.io', 'static.crates.io',
        'proxy.golang.org', 'sum.golang.org',
        'rubygems.org', 'index.rubygems.org',
        'repo.maven.apache.org', 'repo1.maven.org',
        'deb.debian.org', 'security.debian.org',
        'archive.ubuntu.com', 'security.ubuntu.com', 'ports.ubuntu.com',
        'dl-cdn.alpinelinux.org'
    ] AS list
)
UPDATE machines SET destinations = DEFAULT
FROM before WHERE destinations @> list AND destinations <@ list;
