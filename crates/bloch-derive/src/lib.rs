use proc_macro::TokenStream;
use proc_macro_crate::{FoundCrate, crate_name};
use proc_macro2::TokenStream as TokenStream2;
use quote::{ToTokens as _, format_ident, quote};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned as _;
use syn::token::Comma;
use syn::{
    Attribute, Data, DeriveInput, Expr, Field, Fields, Ident, Lifetime, Variant, parse::Parse,
    parse_macro_input, parse_quote,
};

struct ColSpec {
    ident: syn::Ident,
    ty: syn::Type,
    vis: syn::Visibility,
    index: usize,
    name: TokenStream2,
    writer: Option<syn::Type>,
}

/// Reads a block or tuple as a struct of named column readers.
///
/// For a struct `Foo` with one lifetime parameter, the derive implements
/// `bloch::reader::FromBlock` and `TryRead`, and generates `FooItem` with one
/// value per field. Implement `Copy` and `Clone` on the reader, usually with
/// `#[derive(FromBlock, Copy, Clone)]`. Manual implementations can avoid
/// requiring a generic payload to implement `Copy`.
///
/// In a block or named tuple, each field selects the first column with the same
/// name. Override the name with `#[col(name = expr)]`, where `expr` yields a `&str`.
/// Two fields that request the same name read the same column. In an unnamed tuple,
/// fields match by position and the tuple must have exactly as many elements as the struct.
///
/// # Example
///
/// ```
/// # use renamed_bloch as bloch;
/// use bloch::reader::{Array, I64, Map, Str};
/// use bloch::{FromBlock, ParsedBlock};
///
/// const ID_COLUMN: &str = "id";
///
/// #[derive(FromBlock, Copy, Clone)]
/// struct MapRow<'a> {
///     #[col(name = ID_COLUMN)]
///     id: I64<'a>,
///     #[col(name = "arr_map")]
///     maps: Array<'a, Map<'a, Str<'a>, Str<'a>>>,
/// }
///
/// fn pair_count<'a>(block: &'a ParsedBlock<'a>, id: i64) -> bloch::Result<usize> {
///     let mut count = 0;
///     for row in MapRow::rows(block)? {
///         let row = row?;
///         if row.id == id {
///             for map in row.maps {
///                 count += map?.count();
///             }
///         }
///     }
///     Ok(count)
/// }
/// ```
#[proc_macro_derive(FromBlock, attributes(col))]
pub fn derive_from_block(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);

    derive_from_block_inner(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Writes rows for a struct of named column readers. Use alongside `FromBlock`.
///
/// For a reader `Foo`, the derive generates `FooWriter` with one column writer
/// per field. It accepts both `FooItem` from the reader and `FooRow`, which
/// takes `bloch::writer::ValueWriter` values directly. For example, an array
/// reader yields an iterator; callers constructing a `FooRow` can pass a slice.
/// `FooRow` implements `Copy` if all its field values do.
///
/// ```
/// # use renamed_bloch as bloch;
/// use bloch::reader::{Array, I64, Str};
/// use bloch::{BlockWriter, FromBlock, WriteBlock};
///
/// #[derive(FromBlock, WriteBlock, Copy, Clone)]
/// struct Foo<'a> {
///     id: I64<'a>,
///     tags: Array<'a, Str<'a>>,
/// }
///
/// let mut writer = BlockWriter::<FooWriter>::new();
/// writer.write(FooRow { id: 2, tags: &["a", "b"] })?;
/// let mut block = Vec::new();
/// writer.encode(&mut block)?;
/// # Ok::<(), bloch::Error>(())
/// ```
///
/// Each field uses its reader's `bloch::writer::DefaultWriter::Writer` unless
/// `#[col(writer = ...)]` selects another `bloch::writer::FromReader` for that reader.
/// `FooWriter` is generic over its column writers, so successive rows can borrow
/// inputs with different lifetimes. Schemas with only a lifetime parameter supply
/// default column writer types; other schemas use type inference
/// or explicit arguments. `FooWriter` implements `Default` if every column writer
/// does. For a runtime parameter such as a `FixedString` length, use
/// `BlockWriter::from_reader` to copy the reader's settings.
#[proc_macro_derive(WriteBlock, attributes(col))]
pub fn derive_write_block(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);

    derive_write_block_inner(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Derives `bloch::reader::FromVariant` for an enum representing one ClickHouse `Variant` value.
///
/// Give each variant one unnamed payload and declare the variants in the column's
/// discriminator order. The derive uses the payload's `bloch::reader::Readable`
/// reader unless `#[col(reader = ...)]` specifies one. The derive supports
/// enums with no generic parameters or a single lifetime parameter.
///
/// # Example
///
/// ```
/// # use renamed_bloch as bloch;
/// use bloch::reader::{Array, ArrayIter, I64, TryRead as _, Variant};
/// use bloch::FromVariant;
///
/// // ClickHouse assigns the first discriminator to Array(Int64) in this column.
/// #[derive(FromVariant)]
/// enum Value<'a> {
///     #[col(reader = Array<'a, I64<'a>>)]
///     Array(ArrayIter<'a, I64<'a>>),
///     Integer(i64),
///     String(&'a str),
/// }
///
/// fn print_row<'a>(mark: &'a bloch::mark::Mark<'a>, row_index: usize) -> bloch::Result<()> {
///     let reader = Variant::<Value<'_>>::try_from(mark)?;
///     match reader.try_read(row_index)? {
///         Value::Array(values) => println!("{:?}", values.try_collect_vec()?),
///         Value::Integer(value) => println!("{value}"),
///         Value::String(value) => println!("{value}"),
///     }
///     Ok(())
/// }
/// ```
#[proc_macro_derive(FromVariant, attributes(col))]
pub fn derive_from_variant(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);

    derive_from_variant_inner(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Writes a `FromVariant` enum into `Variant` and `VariantNullable` columns.
///
/// Each payload's reader must implement `bloch::writer::DefaultWriter`. The derive
/// writes the enum variant's zero-based position as its discriminator, so declare
/// variants in ClickHouse type-name order. For a named type such as `Geometry`,
/// set `#[col(type_name = "Geometry")]` on the enum and use the order of that type.
#[proc_macro_derive(IntoVariant, attributes(col))]
pub fn derive_into_variant(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);

    derive_into_variant_inner(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn bloch_path() -> Result<TokenStream2, syn::Error> {
    match crate_name("bloch")
        .map_err(|error| syn::Error::new(proc_macro2::Span::call_site(), error))?
    {
        // We use the library name because `crate` can refer to an integration test or example.
        FoundCrate::Itself => Ok(quote! { ::bloch }),
        FoundCrate::Name(name) => {
            let ident = format_ident!("{}", name);
            Ok(quote! { ::#ident })
        }
    }
}

fn derive_from_block_inner(input: &DeriveInput) -> Result<TokenStream2, syn::Error> {
    let bloch = bloch_path()?;
    let fields: &Punctuated<Field, Comma> = extract_fields(input)?;
    let lt = extract_lifetime(input)?;

    let mut specs = Vec::with_capacity(fields.len());
    for (index, field) in fields.iter().enumerate() {
        specs.push(parse_field(field, index)?);
    }

    let ident = &input.ident;
    let vis = &input.vis;
    let item_ident = format_ident!("{}Item", ident);
    let num_fields = specs.len();

    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();

    let mut read_generics = input.generics.clone();
    for ColSpec { ty, .. } in &specs {
        read_generics
            .make_where_clause()
            .predicates
            .push(parse_quote! { #ty: #bloch::reader::TryRead<#lt> });
    }
    let (_, _, item_where) = read_generics.split_for_impl();

    // A reader can implement Copy even when it yields owned values.
    let mut reader_generics = read_generics.clone();
    reader_generics
        .make_where_clause()
        .predicates
        .push(parse_quote! { #ident #ty_generics: ::core::marker::Copy });
    let (_, _, read_where) = reader_generics.split_for_impl();

    let mut mark_generics = reader_generics.clone();
    for ColSpec { ty, .. } in &specs {
        let predicates = &mut mark_generics.make_where_clause().predicates;
        predicates.push(parse_quote! {
            #ty: ::core::convert::TryFrom<&#lt #bloch::mark::Mark<#lt>>
        });
        predicates.push(parse_quote! {
            #bloch::error::Error: ::core::convert::From<
                <#ty as ::core::convert::TryFrom<&#lt #bloch::mark::Mark<#lt>>>::Error,
            >
        });
    }
    let (_, _, mark_where) = mark_generics.split_for_impl();

    let item_fields = specs
        .iter()
        .map(|ColSpec { ident, ty, vis, .. }| {
            quote! { #vis #ident: <#ty as #bloch::reader::TryRead<#lt>>::Item }
        })
        .collect::<Vec<_>>();

    let block_inits = specs
        .iter()
        .map(|ColSpec { ident, name, .. }| {
            quote! {
                #ident: {
                    let name: &str = #name;
                    ::core::convert::TryFrom::try_from(block.mark(name)?)?
                }
            }
        })
        .collect::<Vec<_>>();

    let named_inits = specs
        .iter()
        .map(|ColSpec { ident, name, .. }| {
            quote! {
                #ident: {
                    let name: &str = #name;
                    ::core::convert::TryFrom::try_from(nt.mark(name)?)?
                }
            }
        })
        .collect::<Vec<_>>();

    let positional_inits = specs
        .iter()
        .map(|ColSpec { ident, index, .. }| {
            quote! { #ident: ::core::convert::TryFrom::try_from(&tuple.values[#index])? }
        })
        .collect::<Vec<_>>();

    let read_fields_unchecked = specs
        .iter()
        .map(|ColSpec { ident, .. }| {
            quote! { #ident: #bloch::reader::TryRead::try_read_unchecked(&self.#ident, idx)? }
        })
        .collect::<Vec<_>>();

    let field_lens = specs
        .iter()
        .map(|ColSpec { ident, .. }| quote! { #bloch::reader::TryRead::len(&self.#ident) })
        .collect::<Vec<_>>();

    Ok(quote! {
        #[doc = ::core::concat!("One row from `", ::core::stringify!(#ident), "`, with the item type of each column reader.")]
        #vis struct #item_ident #impl_generics #item_where {
            #(#item_fields,)*
        }

        #[automatically_derived]
        impl #impl_generics #bloch::reader::FromBlock<#lt> for #ident #ty_generics #mark_where {
            fn from_block(block: &#lt #bloch::ParsedBlock<#lt>) -> #bloch::Result<Self> {
                ::core::result::Result::Ok(Self { #(#block_inits,)* })
            }
        }

        #[automatically_derived]
        impl #impl_generics #bloch::reader::TryRead<#lt> for #ident #ty_generics #read_where {
            type Item = #item_ident #ty_generics;
            const NAME: &'static str = ::core::stringify!(#ident);

            #[inline(always)]
            fn len(&self) -> usize {
                let len = #bloch::parse::consts::MAX_NUM_ROWS;
                #( let len = ::core::cmp::min(len, #field_lens); )*
                len
            }

            #[inline(always)]
            unsafe fn try_read_unchecked(&self, idx: usize) -> #bloch::Result<Self::Item> {
                // SAFETY: the caller guarantees idx < len(), and len() never exceeds any field's length.
                unsafe { ::core::result::Result::Ok(#item_ident { #(#read_fields_unchecked,)* }) }
            }
        }

        #[automatically_derived]
        impl #impl_generics ::core::convert::TryFrom<&#lt #bloch::mark::Mark<#lt>>
            for #ident #ty_generics
        #mark_where
        {
            type Error = #bloch::error::Error;

            fn try_from(
                mark: &#lt #bloch::mark::Mark<#lt>,
            ) -> ::core::result::Result<Self, Self::Error> {
                match mark {
                    #bloch::mark::Mark::NamedTuple(nt) => {
                        ::core::result::Result::Ok(Self { #(#named_inits,)* })
                    }
                    #bloch::mark::Mark::Tuple(tuple) => {
                        if tuple.values.len() != #num_fields {
                            return ::core::result::Result::Err(
                                #bloch::error::Error::MismatchedType(
                                    "Tuple",
                                    "Tuple with matching arity",
                                ),
                            );
                        }
                        ::core::result::Result::Ok(Self { #(#positional_inits,)* })
                    }
                    other => ::core::result::Result::Err(#bloch::error::Error::MismatchedType(
                        other.as_str(),
                        "NamedTuple/Tuple",
                    )),
                }
            }
        }
    })
}

// We resolve column writers at 'static so they don't borrow the source block.
// A reader type can mention both 'a and a; only the lifetime should change.
fn static_writer_type(tokens: TokenStream2, lifetime: &Lifetime) -> TokenStream2 {
    let mut lifetime_start = false;
    tokens
        .into_iter()
        .map(|token| {
            let token = match token {
                proc_macro2::TokenTree::Group(group) => {
                    let mut replacement = proc_macro2::Group::new(
                        group.delimiter(),
                        static_writer_type(group.stream(), lifetime),
                    );
                    replacement.set_span(group.span());
                    proc_macro2::TokenTree::Group(replacement)
                }
                proc_macro2::TokenTree::Ident(ident)
                    if lifetime_start && ident == lifetime.ident =>
                {
                    proc_macro2::TokenTree::Ident(Ident::new("static", ident.span()))
                }
                token => token,
            };
            lifetime_start =
                matches!(&token, proc_macro2::TokenTree::Punct(punct) if punct.as_char() == '\'');
            token
        })
        .collect()
}

fn derive_write_block_inner(input: &DeriveInput) -> Result<TokenStream2, syn::Error> {
    let bloch = bloch_path()?;
    let fields = extract_fields(input)?;
    let lt = extract_lifetime(input)?;
    let specs = fields
        .iter()
        .enumerate()
        .map(|(index, field)| parse_field(field, index))
        .collect::<Result<Vec<_>, _>>()?;
    let ident = &input.ident;
    let vis = &input.vis;
    let item_ident = format_ident!("{}Item", ident);
    let writer_ident = format_ident!("{}Writer", ident);
    let num_fields = specs.len();

    let writer_tys: Vec<TokenStream2> = specs
        .iter()
        .map(|ColSpec { ty, writer, .. }| match writer {
            Some(writer) => writer.to_token_stream(),
            None => quote! { <#ty as #bloch::writer::DefaultWriter<#lt>>::Writer },
        })
        .collect();
    let mut generics = input.generics.clone();
    for (ColSpec { ty, writer, .. }, writer_ty) in specs.iter().zip(&writer_tys) {
        let predicates = &mut generics.make_where_clause().predicates;
        predicates.push(parse_quote! { #ty: #bloch::reader::TryRead<#lt> });
        predicates.push(match writer {
            Some(_) => parse_quote! { #writer_ty: #bloch::writer::FromReader<#lt, #ty> },
            None => parse_quote! { #ty: #bloch::writer::DefaultWriter<#lt> },
        });
    }
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();

    // We parameterize the writer by its columns so different source lifetimes can share it.
    let has_writer_defaults = input
        .generics
        .params
        .iter()
        .all(|param| matches!(param, syn::GenericParam::Lifetime(_)));
    let column_params = (0..num_fields)
        .map(|index| format_ident!("__BlochColumn{index}"))
        .collect::<Vec<_>>();
    let mut writer_generics = syn::Generics::default();
    for (param, writer_ty) in column_params.iter().zip(&writer_tys) {
        let mut type_param: syn::TypeParam = parse_quote! { #param: #bloch::writer::ColumnWriter };
        if has_writer_defaults {
            type_param.eq_token = Some(Default::default());
            type_param.default = Some(syn::parse2(static_writer_type(writer_ty.clone(), lt))?);
        }
        writer_generics.params.push(type_param.into());
    }
    let (writer_impl_generics, writer_ty_generics, writer_where) = writer_generics.split_for_impl();
    let resolved_writer = if writer_tys.is_empty() {
        quote! { #writer_ident }
    } else {
        quote! { #writer_ident<#(#writer_tys),*> }
    };

    let mut default_generics = writer_generics.clone();
    for param in &column_params {
        default_generics
            .make_where_clause()
            .predicates
            .push(parse_quote! { #param: ::core::default::Default });
    }
    let (default_impl_generics, _, default_where) = default_generics.split_for_impl();

    let writer_fields = specs
        .iter()
        .zip(&column_params)
        .map(|(ColSpec { ident, vis, .. }, param)| quote! { #vis #ident: #param });
    let writer_defaults = specs.iter().map(|ColSpec { ident, .. }| {
        quote! { #ident: ::core::default::Default::default() }
    });
    let writer_inits = specs
        .iter()
        .map(|ColSpec { ident, ty, .. }| {
            quote! { #ident: #bloch::writer::FromReader::<#lt, #ty>::from_reader(&reader.#ident) }
        })
        .collect::<Vec<_>>();
    let write_fields = specs.iter().map(|ColSpec { ident, ty, .. }| {
        quote! {
            #bloch::writer::FromReader::<#lt, #ty>::write_item(&mut writer.#ident, self.#ident)?;
        }
    });

    // A conditional Copy impl lets rows hold variant payloads that own data.
    let row_ident = format_ident!("{}Row", ident);
    let mut row_generics = generics.clone();
    for writer_ty in &writer_tys {
        row_generics
            .make_where_clause()
            .predicates
            .push(parse_quote! { #writer_ty: #bloch::writer::ValueWriter });
    }
    let (_, _, row_where) = row_generics.split_for_impl();
    let row_value_tys = writer_tys
        .iter()
        .map(|writer_ty| quote! { <#writer_ty as #bloch::writer::ValueWriter>::Value<#lt> })
        .collect::<Vec<_>>();
    let mut copy_generics = row_generics.clone();
    for value_ty in &row_value_tys {
        copy_generics
            .make_where_clause()
            .predicates
            .push(parse_quote! { #value_ty: ::core::marker::Copy });
    }
    let (_, _, copy_where) = copy_generics.split_for_impl();
    let row_fields = specs
        .iter()
        .zip(&row_value_tys)
        .map(|(ColSpec { ident, vis, .. }, value_ty)| quote! { #vis #ident: #value_ty });
    let write_row_fields = specs.iter().map(|ColSpec { ident, .. }| {
        quote! { #bloch::writer::ValueWriter::write(&mut writer.#ident, self.#ident)?; }
    });
    let encode_fields = specs.iter().map(|ColSpec { ident, name, .. }| {
        quote! { #bloch::writer::encode_column(#name, &self.#ident, rows, out)?; }
    });
    let reserve_fields = specs.iter().map(|ColSpec { ident, .. }| {
        quote! { #bloch::writer::ColumnWriter::reserve(&mut self.#ident, rows); }
    });
    let clear_fields = specs.iter().map(|ColSpec { ident, .. }| {
        quote! { #bloch::writer::ColumnWriter::clear(&mut self.#ident); }
    });
    let data_len_fields = specs.iter().map(|ColSpec { ident, .. }| {
        quote! { + #bloch::writer::ColumnWriter::data_len(&self.#ident) }
    });
    let header_len_fields = specs.iter().map(|ColSpec { ident, name, .. }| {
        quote! { + #bloch::writer::column_header_len(#name, &self.#ident, rows) }
    });
    let flush_fields = specs.iter().map(|ColSpec { ident, .. }| {
        quote! { #bloch::writer::ColumnWriter::flush(&mut self.#ident)?; }
    });

    Ok(quote! {
        #[doc = ::core::concat!("Buffers the columns of `", ::core::stringify!(#ident), "` for encoding in field order.")]
        #vis struct #writer_ident #writer_generics {
            #(#writer_fields,)*
        }

        #[automatically_derived]
        impl #default_impl_generics ::core::default::Default
            for #writer_ident #writer_ty_generics #default_where
        {
            fn default() -> Self {
                Self { #(#writer_defaults,)* }
            }
        }

        #[automatically_derived]
        impl #writer_impl_generics #bloch::writer::RowWriter
            for #writer_ident #writer_ty_generics #writer_where
        {
            const NUM_COLUMNS: usize = #num_fields;

            fn reserve(&mut self, rows: usize) {
                #(#reserve_fields)*
            }

            fn clear(&mut self) {
                #(#clear_fields)*
            }

            #[inline(always)]
            fn data_len(&self) -> usize {
                0 #(#data_len_fields)*
            }

            fn header_len(&self, rows: usize) -> usize {
                0 #(#header_len_fields)*
            }

            fn flush(&mut self) -> #bloch::Result<()> {
                #(#flush_fields)*
                ::core::result::Result::Ok(())
            }

            fn encode(
                &self,
                rows: usize,
                out: &mut dyn ::std::io::Write,
            ) -> ::std::io::Result<()> {
                #(#encode_fields)*
                ::std::io::Result::Ok(())
            }
        }

        #[automatically_derived]
        impl #impl_generics #bloch::writer::Row for #item_ident #ty_generics #where_clause {
            type Reader = #ident #ty_generics;
            type Writer = #resolved_writer;

            fn writer(reader: &Self::Reader) -> Self::Writer {
                #writer_ident { #(#writer_inits,)* }
            }

            // We force-inline row writes so loops over wide row structs read fields straight from
            // the source slice.
            #[inline(always)]
            fn write(self, writer: &mut Self::Writer) -> #bloch::Result<()> {
                #(#write_fields)*
                ::core::result::Result::Ok(())
            }
        }

        #[doc = ::core::concat!("Accepts one row of `", ::core::stringify!(#ident), "` values without a source reader.")]
        #vis struct #row_ident #impl_generics #row_where {
            #(#row_fields,)*
        }

        #[automatically_derived]
        impl #impl_generics ::core::clone::Clone for #row_ident #ty_generics #copy_where {
            fn clone(&self) -> Self {
                *self
            }
        }

        #[automatically_derived]
        impl #impl_generics ::core::marker::Copy for #row_ident #ty_generics #copy_where {}

        #[automatically_derived]
        impl #impl_generics #bloch::writer::Row for #row_ident #ty_generics #row_where {
            type Reader = #ident #ty_generics;
            type Writer = #resolved_writer;

            fn writer(reader: &Self::Reader) -> Self::Writer {
                #writer_ident { #(#writer_inits,)* }
            }

            // We force-inline row writes so loops over wide row structs read fields straight from
            // the source slice.
            #[inline(always)]
            fn write(self, writer: &mut Self::Writer) -> #bloch::Result<()> {
                #(#write_row_fields)*
                ::core::result::Result::Ok(())
            }
        }
    })
}

type VariantReader<'i> = (&'i Ident, TokenStream2);

fn variant_readers<'i>(
    input: &'i DeriveInput,
    bloch: &TokenStream2,
) -> Result<(Lifetime, Vec<VariantReader<'i>>), syn::Error> {
    let Data::Enum(en) = &input.data else {
        return Err(syn::Error::new(
            input.span(),
            "FromVariant/IntoVariant only support enums",
        ));
    };
    if en.variants.is_empty() {
        return Err(syn::Error::new(
            input.span(),
            "FromVariant/IntoVariant require at least one variant",
        ));
    }
    // 255 is the NULL discriminator.
    if en.variants.len() >= 255 {
        return Err(syn::Error::new(
            input.span(),
            "Variant supports at most 254 variants",
        ));
    }

    // An enum with owned payloads can omit the lifetime, but its reader still needs one.
    let lt = match extract_optional_lifetime(input)? {
        Some(lt) => lt.clone(),
        None => Lifetime::new("'bloch", proc_macro2::Span::call_site()),
    };

    let mut readers = Vec::with_capacity(en.variants.len());
    for variant in &en.variants {
        let payload = extract_payload(variant)?;
        let reader_ty = match col_attr::<syn::Type>(&variant.attrs, "reader")? {
            Some(ty) => ty.to_token_stream(),
            None => quote! { <#payload as #bloch::reader::Readable<#lt>>::Reader },
        };
        readers.push((&variant.ident, reader_ty));
    }
    Ok((lt, readers))
}

fn derive_from_variant_inner(input: &DeriveInput) -> Result<TokenStream2, syn::Error> {
    let bloch = bloch_path()?;
    let (lt, readers) = variant_readers(input, &bloch)?;
    let ident = &input.ident;
    let (_, ty_generics, _) = input.generics.split_for_impl();
    let num_variants = readers.len();

    let reader_tys = readers.iter().map(|(_, ty)| ty);
    let read_arms = readers.iter().enumerate().map(|(index, (var_ident, _))| {
        let tuple_idx = syn::Index::from(index);
        quote! {
            #index => ::core::result::Result::Ok(Self::#var_ident(
                #bloch::reader::TryRead::try_read(&readers.#tuple_idx, idx)?,
            ))
        }
    });
    let init_exprs = (0..num_variants)
        .map(|index| quote! { ::core::convert::TryFrom::try_from(&marks[#index])? });

    let arity_msg = format!("{ident} ({num_variants} variants)");
    let disc_msg = format!("{ident} discriminators");

    Ok(quote! {
        #[automatically_derived]
        impl<#lt> #bloch::reader::FromVariant<#lt> for #ident #ty_generics {
            type Readers = (#(#reader_tys,)*);

            fn from_marks(
                marks: &#lt [#bloch::mark::Mark<#lt>],
            ) -> #bloch::Result<Self::Readers> {
                if marks.len() != #num_variants {
                    return ::core::result::Result::Err(
                        #bloch::error::Error::MismatchedType("Variant", #arity_msg),
                    );
                }
                ::core::result::Result::Ok((#(#init_exprs,)*))
            }

            #[inline(always)]
            fn read(
                readers: &Self::Readers,
                discriminator: usize,
                idx: usize,
            ) -> #bloch::Result<Self> {
                match discriminator {
                    #(#read_arms,)*
                    _ => ::core::result::Result::Err(
                        #bloch::error::Error::IndexOutOfBounds(discriminator, #disc_msg),
                    ),
                }
            }
        }
    })
}

fn derive_into_variant_inner(input: &DeriveInput) -> Result<TokenStream2, syn::Error> {
    let bloch = bloch_path()?;
    let (lt, readers) = variant_readers(input, &bloch)?;
    let ident = &input.ident;
    let vis = &input.vis;
    let name_ident = format_ident!("{}VariantValue", ident);
    let (_, ty_generics, _) = input.generics.split_for_impl();
    let type_name = match col_attr::<syn::LitStr>(&input.attrs, "type_name")? {
        Some(name) => quote! { ::core::option::Option::Some(#name) },
        None => quote! { ::core::option::Option::None },
    };

    let writer_tys = readers
        .iter()
        .map(|(_, ty)| quote! { <#ty as #bloch::writer::DefaultWriter<#lt>>::Writer })
        .collect::<Vec<_>>();
    // We name the writers at 'static so the marker can serve values of any lifetime.
    let column_tys = writer_tys
        .iter()
        .map(|ty| static_writer_type(ty.clone(), &lt))
        .collect::<Vec<_>>();
    let type_names = (0..readers.len()).map(|index| {
        let tuple_idx = syn::Index::from(index);
        quote! { #bloch::writer::ColumnWriter::type_name(&columns.#tuple_idx) }
    });
    let writer_inits = readers.iter().enumerate().map(|(index, (_, ty))| {
        let tuple_idx = syn::Index::from(index);
        quote! { #bloch::writer::FromReader::<#lt, #ty>::from_reader(&readers.#tuple_idx) }
    });
    let write_arms = readers.iter().enumerate().map(|(index, (var_ident, ty))| {
        let tuple_idx = syn::Index::from(index);
        let discriminator = u8::try_from(index).expect("variant_readers bounds the count");
        quote! {
            Self::#var_ident(value) => {
                #bloch::writer::FromReader::<#lt, #ty>::write_item(&mut columns.#tuple_idx, value)?;
                ::core::result::Result::Ok(#discriminator)
            }
        }
    });

    Ok(quote! {
        #[doc = ::core::concat!("Selects the column writers for `", ::core::stringify!(#ident), "` across input lifetimes.")]
        #vis struct #name_ident;

        #[automatically_derived]
        impl #bloch::writer::VariantValue for #name_ident {
            const TYPE_NAME: ::core::option::Option<&'static str> = #type_name;
            type Value<#lt> = #ident #ty_generics;
            type Columns = (#(#column_tys,)*);

            fn type_names(columns: &Self::Columns) -> ::std::vec::Vec<::std::borrow::Cow<'static, str>> {
                ::std::vec![#(#type_names,)*]
            }
        }

        #[automatically_derived]
        impl<#lt> #bloch::writer::IntoVariant<#lt> for #ident #ty_generics {
            type Marker = #name_ident;

            fn columns(readers: &Self::Readers) -> (#(#writer_tys,)*) {
                (#(#writer_inits,)*)
            }

            fn write(self, columns: &mut (#(#writer_tys,)*)) -> #bloch::Result<u8> {
                match self {
                    #(#write_arms)*
                }
            }
        }
    })
}

fn extract_payload(variant: &Variant) -> Result<&syn::Type, syn::Error> {
    let Fields::Unnamed(fields) = &variant.fields else {
        return Err(syn::Error::new(
            variant.span(),
            "FromVariant variants must have exactly one unnamed payload, e.g. `Num(i64)`",
        ));
    };

    let mut iter = fields.unnamed.iter();
    let (Some(payload), None) = (iter.next(), iter.next()) else {
        return Err(syn::Error::new(
            variant.span(),
            "FromVariant variants must have exactly one unnamed payload, e.g. `Num(i64)`",
        ));
    };

    Ok(&payload.ty)
}

fn extract_lifetime(input: &DeriveInput) -> Result<&Lifetime, syn::Error> {
    let mut lifetimes = input.generics.lifetimes();
    match (lifetimes.next(), lifetimes.next()) {
        (Some(first), None) => Ok(&first.lifetime),
        (None, _) => Err(syn::Error::new(
            input.generics.span(),
            "FromBlock requires exactly one lifetime parameter",
        )),
        (Some(_), Some(second)) => Err(syn::Error::new(
            second.span(),
            "at most one lifetime parameter is supported",
        )),
    }
}

fn extract_optional_lifetime(input: &DeriveInput) -> Result<Option<&Lifetime>, syn::Error> {
    if input.generics.type_params().next().is_some()
        || input.generics.const_params().next().is_some()
    {
        return Err(syn::Error::new(
            input.generics.span(),
            "type or const parameters are not supported",
        ));
    }

    let mut lifetimes = input.generics.lifetimes();
    match (lifetimes.next(), lifetimes.next()) {
        (None, _) => Ok(None),
        (Some(first), None) => Ok(Some(&first.lifetime)),
        (Some(_), Some(second)) => Err(syn::Error::new(
            second.span(),
            "at most one lifetime parameter is supported",
        )),
    }
}

fn parse_field(field: &Field, index: usize) -> Result<ColSpec, syn::Error> {
    let Some(ident) = field.ident.clone() else {
        return Err(syn::Error::new(
            field.span(),
            "FromBlock only supports structs with named fields",
        ));
    };

    let (name, writer) = parse_field_attrs(field)?;
    let name = match name {
        Some(expr) => expr.to_token_stream(),
        None => {
            let repr = ident.to_string();
            let repr = repr.strip_prefix("r#").unwrap_or(&repr);
            syn::LitStr::new(repr, ident.span()).to_token_stream()
        }
    };

    Ok(ColSpec {
        ident,
        ty: field.ty.clone(),
        vis: field.vis.clone(),
        index,
        name,
        writer,
    })
}

fn parse_field_attrs(field: &Field) -> Result<(Option<Expr>, Option<syn::Type>), syn::Error> {
    let mut name = None;
    let mut writer = None;
    for attr in field.attrs.iter().filter(|a| a.path().is_ident("col")) {
        attr.parse_nested_meta(|meta| {
            let duplicate = if meta.path.is_ident("name") {
                name.replace(meta.value()?.parse()?).is_some()
            } else if meta.path.is_ident("writer") {
                writer.replace(meta.value()?.parse()?).is_some()
            } else {
                return Err(meta.error("only `name` and `writer` are supported here"));
            };
            if duplicate {
                return Err(meta.error("duplicate attribute"));
            }
            Ok(())
        })?;
    }
    Ok((name, writer))
}

fn col_attr<T: Parse>(attrs: &[Attribute], key: &str) -> Result<Option<T>, syn::Error> {
    let mut value = None;
    for attr in attrs.iter().filter(|a| a.path().is_ident("col")) {
        attr.parse_nested_meta(|meta| {
            if !meta.path.is_ident(key) {
                return Err(meta.error(format!("only `{key}` is supported here")));
            }
            if value.replace(meta.value()?.parse::<T>()?).is_some() {
                return Err(meta.error(format!("duplicate `{key}` attribute")));
            }
            Ok(())
        })?;
    }
    Ok(value)
}

fn extract_fields(input: &DeriveInput) -> Result<&Punctuated<Field, Comma>, syn::Error> {
    match &input.data {
        Data::Struct(s) => match &s.fields {
            Fields::Named(named) => Ok(&named.named),
            other => {
                let repr = other.to_token_stream().to_string();
                Err(syn::Error::new(
                    s.struct_token.span,
                    format!(
                        "FromBlock only supports structs with named fields; you provided: {repr}"
                    ),
                ))
            }
        },
        Data::Enum(en) => {
            let repr = en.enum_token.to_token_stream().to_string();
            Err(syn::Error::new(
                input.span(),
                format!("FromBlock only supports structs; you provided: {repr}"),
            ))
        }
        Data::Union(un) => {
            let repr = un.union_token.to_token_stream().to_string();
            Err(syn::Error::new(
                input.span(),
                format!("FromBlock only supports structs; you provided: {repr}"),
            ))
        }
    }
}
