use eframe::egui;
use protobuf::reflect::{ReflectValueRef, RuntimeFieldType};

#[derive(PartialEq)]
enum ByteFormat {
    Binary,
    Hex,
    Decimal,
}

pub struct ParsedProtos {
    definitions: Vec<Parsed>,
    selected: Option<usize>,
    output_format: ByteFormat,
    pub(crate) write_buf: Vec<u8>,
    pub(crate) read_buf: Vec<u8>,
    pub(crate) show_buf: bool,
    readonly: bool,
}

type SortedMessages = (Vec<DependentMessageKind>, HashMap<String, TopInfo>);

impl ParsedProtos {
    pub(crate) fn new(defs: Vec<(FileDescriptor, SortedMessages)>, readonly: bool) -> Self {
        let mut definitions = vec![];

        for (_, (defs, _)) in defs {
            for def in defs {
                let parsed = match def {
                    DependentMessageKind::Enum(e) => Parsed::Enum(ParsedUserEnum::new(&e, None)),
                    DependentMessageKind::Message(m, _) => {
                        Parsed::Message(ParsedUserMessage::new_singular(&m))
                    }
                };
                definitions.push(parsed);
            }
        }
        Self {
            definitions,
            selected: None,
            output_format: ByteFormat::Hex,
            write_buf: vec![],
            read_buf: vec![],
            show_buf: false,
            readonly,
        }
    }

    pub fn display(&mut self, ui: &mut egui::Ui) {
        let mut show_buf = false;
        for (id, parsed) in self.definitions.iter_mut().enumerate() {
            let show = match self.selected {
                Some(num) => num == id,
                None => false,
            };

            ui.horizontal(|ui| {
                if ui.add(egui::RadioButton::new(show, "")).clicked() {
                    self.selected = Some(id);
                }

                if parsed
                    .display(show, &mut self.write_buf, self.readonly, ui)
                    .is_some()
                {
                    show_buf = true;
                }
            });
        }

        if show_buf {
            let bytes = &self.write_buf;
            ui.vertical(|ui| {
                ui.label("output format");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.output_format, ByteFormat::Hex, "hexidecimal");
                    ui.radio_value(&mut self.output_format, ByteFormat::Decimal, "decimal");
                    ui.radio_value(&mut self.output_format, ByteFormat::Binary, "binary");
                });

                use core::fmt;

                struct Binary<'a>(&'a [u8]);

                impl fmt::Binary for Binary<'_> {
                    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
                        write!(f, "[")?;
                        let vec = &self.0;

                        for (count, n) in vec.iter().enumerate() {
                            if count == 0 {
                                writeln!(f, "\n")?;
                            }
                            writeln!(f, "\t0b{n:b},")?;
                        }
                        write!(f, "]")?;
                        Ok(())
                    }
                }

                let output = match self.output_format {
                    ByteFormat::Hex => format!("{bytes:#x?}"),
                    ByteFormat::Decimal => format!("{bytes:#?}"),
                    ByteFormat::Binary => format!("{:#b}", Binary(bytes)),
                };

                ui.horizontal(|ui| {
                    ui.label(format!("output (len: {}): {output}", bytes.len()));
                });
            });
        }
        self.show_buf = show_buf;
    }

    pub fn parse_from_buf(&mut self, buf: &[u8]) -> Result<Option<()>, protobuf::Error> {
        Self::parse_from_bytes(self.selected, &mut self.definitions, buf)
    }

    pub fn parse_from_self_buf(&mut self) -> Result<Option<()>, protobuf::Error> {
        if self.write_buf.is_empty() || self.write_buf == self.read_buf {
            self.write_buf.clear();
            return Ok(Some(()));
        }

        core::mem::swap(&mut self.read_buf, &mut self.write_buf);
        self.write_buf.clear();
        Self::parse_from_bytes(self.selected, &mut self.definitions, &self.read_buf)
    }

    fn parse_from_bytes(
        selected: Option<usize>,
        definitions: &mut [Parsed],
        buf: &[u8],
    ) -> Result<Option<()>, protobuf::Error> {
        let Some(id) = selected else {
            return Ok(None);
        };

        let Some(parsed) = definitions.get_mut(id) else {
            return Ok(None);
        };

        match parsed {
            Parsed::Message(m) => {
                let msg = m.desc.parse_from_bytes(buf)?;
                let msg_desc = msg.descriptor_dyn();
                m.parse_from_root_msg(&msg_desc, &*msg);
                Ok(Some(()))
            }
            //FIXME: support for writing enums using coded input straems
            Parsed::Enum(_e) => Ok(None),
        }
    }
}

use crate::topo_sort::DependentMessageKind;
use crate::topo_sort::TopInfo;
use std::collections::HashMap;

use protobuf::reflect::{
    EnumDescriptor, FieldDescriptor, FileDescriptor, MessageDescriptor, OneofDescriptor,
};

enum ParsedTy {
    Singular(BuiltinTy<Optional, Literal>),
    Repeated(BuiltinTy<(), Repeated>),
    Map(BuiltinTy<(), Repeated>, BuiltinTy<(), Repeated>),
    Oneof(ParsedUserOneof),
}

impl ParsedTy {
    fn new(field: &FieldDescriptor) -> Self {
        match field.runtime_field_type() {
            RuntimeFieldType::Singular(t) => ParsedTy::Singular(BuiltinTy::new_singular(t, field)),
            RuntimeFieldType::Repeated(t) => ParsedTy::Repeated(BuiltinTy::new_repeated(t, field)),
            RuntimeFieldType::Map(a, b) => ParsedTy::Map(
                BuiltinTy::new_repeated(a, field),
                BuiltinTy::new_repeated(b, field),
            ),
        }
    }

    fn display(&mut self, show: bool, readonly: bool, ui: &mut egui::Ui) {
        let ty = match self {
            Self::Singular(s) => s.ty().to_owned(),
            Self::Repeated(r) => format!("Vec<{}>", r.ty()),
            Self::Map(k, v) => format!("HashMap<{}, {}>", k.ty(), v.ty()),
            Self::Oneof(..) => String::new(),
        };

        ui.label(ty);

        if show {
            match self {
                Self::Singular(s) => s.display(show, readonly, ui),
                Self::Repeated(s) => s.display(show, readonly, ui),
                Self::Map(_a, _b) => todo!("support for map"),
                Self::Oneof(o) => o.display(readonly, ui),
            }
        }
    }

    fn update(&mut self, field_name: Option<&FieldDescriptor>, msg: &mut dyn protobuf::MessageDyn) {
        match self {
            Self::Singular(s) => s.update(field_name.unwrap(), msg),
            Self::Repeated(s) => s.update(field_name.unwrap(), msg),
            Self::Oneof(s) => s.update(msg),
            _ => todo!("support for map"),
        }
    }

    fn parse_from_msg(&mut self, field: &FieldDescriptor, msg: &dyn protobuf::MessageDyn) {
        match self {
            Self::Singular(_) if !field.is_singular() => (),
            Self::Singular(s) => s.parse_from_msg(field, msg),
            Self::Repeated(_) if !field.is_repeated() => (),
            Self::Repeated(s) => s.parse_from_msg(field, msg),
            Self::Map(..) if !field.is_map() => (),
            Self::Map(..) => {
                todo!()
            }
            _ => unreachable!(),
        }
    }
}

pub trait TyParse: Sized {
    fn parse(input: &mut str) -> Option<Self>;
}

macro_rules! ty_parse_impl {
    ($($t:ty,)*) => {
        $(
            impl TyParse for $t {
                fn parse(input: &mut str) -> Option<Self> {
                    input.make_ascii_lowercase();
                    std::str::FromStr::from_str(input).ok()
                }
            }
         )*
    }
}

ty_parse_impl! {
    u32,
    u64,
    i32,
    i64,
    f32,
    f64,
    bool,
}

impl TyParse for String {
    fn parse(input: &mut str) -> Option<String> {
        Some(input.to_owned())
    }
}

impl TyParse for Vec<u8> {
    fn parse(_input: &mut str) -> Option<Self> {
        todo!()
    }
}

pub trait MsgParse: Sized {
    fn parse_msg(reflect_val: ReflectValueRef<'_>) -> Option<Self>;
}

macro_rules! msg_parse_impl {
    ($([$t:ty, $v:ident],)*) => {
        $(
            impl MsgParse for $t {
                fn parse_msg(val: ReflectValueRef<'_>) -> Option<Self> {
                    match val {
                        ReflectValueRef::$v(i) => Some(i),
                        _ => None,
                    }
                }
            }
         )*
    }
}

msg_parse_impl! {
    [u32, U32],
    [u64, U64],
    [i32, I32],
    [i64, I64],
    [f32, F32],
    [f64, F64],
    [bool, Bool],
}

impl MsgParse for Vec<u8> {
    fn parse_msg(val: ReflectValueRef<'_>) -> Option<Self> {
        match val {
            ReflectValueRef::Bytes(b) => Some(b.to_owned()),
            _ => None,
        }
    }
}

impl MsgParse for String {
    fn parse_msg(val: ReflectValueRef<'_>) -> Option<Self> {
        match val {
            ReflectValueRef::String(s) => Some(s.to_owned()),
            _ => None,
        }
    }
}

pub trait TyStorage {
    type Stored<K>;
    type ReflectStorage<'a>;
    fn display<T: TyDisplay, U>(
        storage: &mut Self::Stored<(T, U)>,
        readonly: bool,
        ui: &mut egui::Ui,
    );
    fn parse<T: TyParse + Default>(storage: &mut Self::Stored<(T, String)>, ui: &mut egui::Ui);
    fn update<'a, T: 'a, U: 'a>(
        field_name: &FieldDescriptor,
        msg: &mut dyn protobuf::MessageDyn,
        storage: &'a mut Self::Stored<(T, U)>,
        cb: impl Fn(&'a mut T, &'a mut U) -> protobuf::reflect::ReflectValueBox,
    );
    fn foreach_mut<'a, T: 'a, U: 'a>(
        storage: &'a mut Self::Stored<(T, U)>,
    ) -> impl Iterator<Item = &'a mut (T, U)>;
    fn parse_from_msg<T: MsgParse, U: Default>(
        storage: &mut Self::Stored<(T, U)>,
        msg: Self::ReflectStorage<'_>,
    );
    fn storage_from_field<'a>(
        field: &FieldDescriptor,
        msg: &'a dyn protobuf::MessageDyn,
    ) -> Self::ReflectStorage<'a>;
    fn foreach_in_storage<T, U>(
        storage: &mut Self::Stored<(T, U)>,
        ref_storage: Self::ReflectStorage<'_>,
        f: impl Fn(ReflectValueRef) -> Option<(T, U)>,
    );
}

impl TyStorage for () {
    type Stored<K> = ();
    type ReflectStorage<'a> = ();

    fn display<T: TyDisplay, U>(_: &mut Self::Stored<(T, U)>, _: bool, _: &mut egui::Ui) {
        unreachable!()
    }
    fn parse<T: TyParse + Default>(_: &mut Self::Stored<(T, String)>, _: &mut egui::Ui) {
        unreachable!()
    }
    fn update<'a, T: 'a, U: 'a>(
        _: &FieldDescriptor,
        _: &mut dyn protobuf::MessageDyn,
        _: &'a mut Self::Stored<(T, U)>,
        _: impl Fn(&'a mut T, &'a mut U) -> protobuf::reflect::ReflectValueBox,
    ) {
        unreachable!()
    }
    fn foreach_mut<'a, T: 'a, U: 'a>(
        _: &'a mut Self::Stored<(T, U)>,
    ) -> impl Iterator<Item = &'a mut (T, U)> {
        std::iter::empty()
    }

    fn parse_from_msg<T: MsgParse, U: Default>(
        _: &mut Self::Stored<(T, U)>,
        _: Self::ReflectStorage<'_>,
    ) {
        unreachable!()
    }

    fn storage_from_field<'a>(
        _: &FieldDescriptor,
        _: &'a dyn protobuf::MessageDyn,
    ) -> Self::ReflectStorage<'a> {
        unreachable!()
    }
    fn foreach_in_storage<T, U>(
        _: &mut Self::Stored<(T, U)>,
        _: Self::ReflectStorage<'_>,
        _: impl Fn(ReflectValueRef) -> Option<(T, U)>,
    ) {
        unreachable!()
    }
}

pub struct Optional;
impl TyStorage for Optional {
    type Stored<K> = Option<K>;
    type ReflectStorage<'a> = ();

    fn display<T: TyDisplay, U>(
        storage: &mut Self::Stored<(T, U)>,
        readonly: bool,
        ui: &mut egui::Ui,
    ) {
        if !readonly && let Some((ty, _)) = storage.as_mut() {
            ui.label("default: ");
            ty.display_ty(readonly, ui)
        }
    }

    fn parse<T: TyParse + Default>(_: &mut Self::Stored<(T, String)>, _: &mut egui::Ui) {
        unreachable!()
    }
    fn update<'a, T: 'a, U: 'a>(
        _: &FieldDescriptor,
        _: &mut dyn protobuf::MessageDyn,
        _: &'a mut Self::Stored<(T, U)>,
        _: impl Fn(&'a mut T, &'a mut U) -> protobuf::reflect::ReflectValueBox,
    ) {
        unreachable!()
    }

    fn foreach_mut<'a, T: 'a, U: 'a>(
        _: &'a mut Self::Stored<(T, U)>,
    ) -> impl Iterator<Item = &'a mut (T, U)> {
        std::iter::empty()
    }

    fn parse_from_msg<T: MsgParse, U: Default>(
        _: &mut Self::Stored<(T, U)>,
        _: Self::ReflectStorage<'_>,
    ) {
        unreachable!()
    }

    fn storage_from_field<'a>(
        _: &FieldDescriptor,
        _: &'a dyn protobuf::MessageDyn,
    ) -> Self::ReflectStorage<'a> {
        unreachable!()
    }

    fn foreach_in_storage<T, U>(
        _: &mut Self::Stored<(T, U)>,
        _: Self::ReflectStorage<'_>,
        _: impl Fn(ReflectValueRef) -> Option<(T, U)>,
    ) {
        unreachable!()
    }
}

pub struct Literal;

impl TyStorage for Literal {
    type Stored<K> = K;
    type ReflectStorage<'a> = protobuf::reflect::ReflectValueRef<'a>;
    fn display<T: TyDisplay, U>(
        storage: &mut Self::Stored<(T, U)>,
        readonly: bool,
        ui: &mut egui::Ui,
    ) {
        storage.0.display_ty(readonly, ui)
    }

    fn parse<T: TyParse + Default>(storage: &mut Self::Stored<(T, String)>, ui: &mut egui::Ui) {
        let input = &mut storage.1;
        ui.text_edit_singleline(input);

        if let Some(parsed) = T::parse(input) {
            storage.0 = parsed;
        }

        if input.is_empty() {
            storage.0 = T::default();
        }
    }

    fn update<'a, T: 'a, U: 'a>(
        field_name: &FieldDescriptor,
        msg: &mut dyn protobuf::MessageDyn,
        storage: &'a mut Self::Stored<(T, U)>,
        cb: impl Fn(&'a mut T, &'a mut U) -> protobuf::reflect::ReflectValueBox,
    ) {
        let res = cb(&mut storage.0, &mut storage.1);
        field_name.set_singular_field(msg, res);
    }
    fn foreach_mut<'a, T: 'a, U: 'a>(
        storage: &'a mut Self::Stored<(T, U)>,
    ) -> impl Iterator<Item = &'a mut (T, U)> {
        std::iter::once(storage)
    }

    fn parse_from_msg<T: MsgParse, U: Default>(
        storage: &mut Self::Stored<(T, U)>,
        msg: Self::ReflectStorage<'_>,
    ) {
        if let Some(m) = T::parse_msg(msg) {
            storage.0 = m;
        }
    }

    fn storage_from_field<'a>(
        field: &FieldDescriptor,
        msg: &'a dyn protobuf::MessageDyn,
    ) -> Self::ReflectStorage<'a> {
        field.get_singular_field_or_default(msg)
    }

    fn foreach_in_storage<T, U>(
        storage: &mut Self::Stored<(T, U)>,
        ref_storage: Self::ReflectStorage<'_>,
        f: impl Fn(ReflectValueRef) -> Option<(T, U)>,
    ) {
        if let Some((f, _)) = f(ref_storage) {
            storage.0 = f;
        }
    }
}

pub struct Repeated;

impl TyStorage for Repeated {
    type Stored<K> = Vec<K>;
    type ReflectStorage<'a> = protobuf::reflect::ReflectRepeatedRef<'a>;

    fn display<T: TyDisplay, U>(
        storage: &mut Self::Stored<(T, U)>,
        readonly: bool,
        ui: &mut egui::Ui,
    ) {
        for (stored, _) in storage {
            stored.display_ty(readonly, ui)
        }
    }

    fn parse<T: TyParse + Default>(_storage: &mut Self::Stored<(T, String)>, _ui: &mut egui::Ui) {
        todo!("parse repeated fields")
    }

    fn update<'a, T: 'a, U: 'a>(
        _field_name: &FieldDescriptor,
        _msg: &mut dyn protobuf::MessageDyn,
        _storage: &'a mut Self::Stored<(T, U)>,
        _cb: impl Fn(&'a mut T, &'a mut U) -> protobuf::reflect::ReflectValueBox,
    ) {
        todo!("update repeated fields")
    }

    fn foreach_mut<'a, T: 'a, U: 'a>(
        storage: &'a mut Self::Stored<(T, U)>,
    ) -> impl Iterator<Item = &'a mut (T, U)> {
        storage.iter_mut()
    }

    fn parse_from_msg<T: MsgParse, U: Default>(
        storage: &mut Self::Stored<(T, U)>,
        msg: Self::ReflectStorage<'_>,
    ) {
        *storage = (0..msg.len())
            .map(|idx| msg.get(idx))
            .filter_map(T::parse_msg)
            .map(|t| (t, Default::default()))
            .collect::<Vec<_>>();
    }

    fn storage_from_field<'a>(
        field: &FieldDescriptor,
        msg: &'a dyn protobuf::MessageDyn,
    ) -> Self::ReflectStorage<'a> {
        field.get_repeated(msg)
    }

    fn foreach_in_storage<T, U>(
        storage: &mut Self::Stored<(T, U)>,
        ref_storage: Self::ReflectStorage<'_>,
        f: impl Fn(ReflectValueRef) -> Option<(T, U)>,
    ) {
        *storage = (0..ref_storage.len())
            .map(|id| ref_storage.get(id))
            .filter_map(f)
            .collect::<Vec<_>>();
    }
}

pub trait TyDisplay {
    fn display_ty(&mut self, readonly: bool, ui: &mut egui::Ui);
}

macro_rules! ty_display_impl {
    ($($t:ty,)*) => {
        $(
            impl TyDisplay for $t {
                fn display_ty(&mut self, _: bool, ui: &mut egui::Ui) {
                    ui.label(format!("{self:?}"));
                }
            }
         )*
    }
}

ty_display_impl! {
    i32,
    i64,
    u32,
    u64,
    f32,
    f64,
    bool,
    String,
    Vec<u8>,
}

impl<T: TyDisplay> TyDisplay for Vec<T> {
    fn display_ty(&mut self, readonly: bool, ui: &mut egui::Ui) {
        for t in self.iter_mut() {
            t.display_ty(readonly, ui);
        }
    }
}

impl TyDisplay for ParsedField {
    fn display_ty(&mut self, readonly: bool, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(&self.name);
            self.ty.display(true, readonly, ui)
        });
    }
}

struct TyValue<S: TyStorage, V: TyStorage, D> {
    default: S::Stored<(D, String)>,
    value: V::Stored<(D, String)>,
}

impl<S: TyStorage, V: TyStorage, D> TyValue<S, V, D>
where
    V::Stored<(D, String)>: Default,
{
    fn new(default: S::Stored<(D, String)>) -> Self {
        Self {
            default,
            value: Default::default(),
        }
    }
}

impl<S: TyStorage, V: TyStorage, D> TyValue<S, V, D> {
    fn parse_and_display(&mut self, readonly: bool, ui: &mut egui::Ui)
    where
        D: TyDisplay + TyParse + Default,
    {
        <S as TyStorage>::display(&mut self.default, readonly, ui);
        if !readonly {
            <V as TyStorage>::parse(&mut self.value, ui);
        }
        <V as TyStorage>::display(&mut self.value, readonly, ui);
    }

    fn update(
        &mut self,
        field_name: &FieldDescriptor,
        msg: &mut dyn protobuf::MessageDyn,
        cb: impl Fn(&mut D) -> protobuf::reflect::ReflectValueBox,
    ) {
        let inner_cb = |val, _| cb(val);
        V::update(field_name, msg, &mut self.value, inner_cb)
    }

    fn parse_from_msg(&mut self, field: &FieldDescriptor, msg: &dyn protobuf::MessageDyn)
    where
        D: MsgParse,
    {
        let ref_storage = <V as TyStorage>::storage_from_field(field, msg);
        <V as TyStorage>::parse_from_msg(&mut self.value, ref_storage)
    }
}

enum BuiltinTy<S: TyStorage, V: TyStorage> {
    I32(TyValue<S, V, i32>),
    I64(TyValue<S, V, i64>),
    U32(TyValue<S, V, u32>),
    U64(TyValue<S, V, u64>),
    F32(TyValue<S, V, f32>),
    F64(TyValue<S, V, f64>),
    Bool(TyValue<S, V, bool>),
    String(TyValue<S, V, String>),
    VecU8(TyValue<S, V, Vec<u8>>),
    Enum(ParsedUserEnum<V>),
    Message(ParsedUserMessage<V>),
}

use protobuf::reflect::RuntimeType;

macro_rules! builtin_ty_impl {
    ($field:expr) => {
        match $field.singular_default_value() {
            ReflectValueRef::U32(i) => BuiltinTy::U32(TyValue::new(Some((i, String::new())))),
            ReflectValueRef::U64(i) => BuiltinTy::U64(TyValue::new(Some((i, String::new())))),
            ReflectValueRef::I32(i) => BuiltinTy::I32(TyValue::new(Some((i, String::new())))),
            ReflectValueRef::I64(i) => BuiltinTy::I64(TyValue::new(Some((i, String::new())))),
            ReflectValueRef::F32(i) => BuiltinTy::F32(TyValue::new(Some((i, String::new())))),
            ReflectValueRef::F64(i) => BuiltinTy::F64(TyValue::new(Some((i, String::new())))),
            ReflectValueRef::Bool(i) => BuiltinTy::Bool(TyValue::new(Some((i, String::new())))),
            ReflectValueRef::String(i) => {
                BuiltinTy::String(TyValue::new(Some((i.to_owned(), String::new()))))
            }
            ReflectValueRef::Bytes(i) => {
                BuiltinTy::VecU8(TyValue::new(Some((i.to_owned(), String::new()))))
            }
            ReflectValueRef::Enum(desc, default) => {
                BuiltinTy::Enum(ParsedUserEnum::new(&desc, Some(default)))
            }
            _ => unreachable!(),
        }
    };
}

impl BuiltinTy<Optional, Literal> {
    fn new_singular(ty: RuntimeType, field: &FieldDescriptor) -> Self {
        match ty {
            RuntimeType::Message(m) => BuiltinTy::Message(ParsedUserMessage::new_singular(&m)),
            _ => builtin_ty_impl!(field),
        }
    }
}

impl<S: TyStorage, V: TyStorage> BuiltinTy<S, V> {
    fn display(&mut self, show: bool, readonly: bool, ui: &mut egui::Ui) {
        if show {
            match self {
                Self::U32(i) => i.parse_and_display(readonly, ui),
                Self::U64(i) => i.parse_and_display(readonly, ui),
                Self::I32(i) => i.parse_and_display(readonly, ui),
                Self::I64(i) => i.parse_and_display(readonly, ui),
                Self::F32(i) => i.parse_and_display(readonly, ui),
                Self::F64(i) => i.parse_and_display(readonly, ui),
                Self::Bool(i) => i.parse_and_display(readonly, ui),
                Self::String(i) => i.parse_and_display(readonly, ui),
                Self::VecU8(i) => i.parse_and_display(readonly, ui),
                Self::Enum(i) => i.display(true, false, readonly, ui),
                Self::Message(i) => i.display(true, false, readonly, ui),
            }
        }
    }

    fn ty(&self) -> &str {
        match self {
            Self::U32(_) => "u32",
            Self::U64(_) => "u64",
            Self::I32(_) => "i32",
            Self::I64(_) => "i64",
            Self::F32(_) => "f32",
            Self::F64(_) => "f64",
            Self::Bool(_) => "bool",
            Self::String(_) => "String",
            Self::VecU8(_) => "Vec<u8>",
            Self::Enum(i) => &i.parsed.name,
            Self::Message(i) => &i.name,
        }
    }

    fn update(&mut self, field_name: &FieldDescriptor, msg: &mut dyn protobuf::MessageDyn) {
        use protobuf::reflect::ReflectValueBox;
        match self {
            Self::U32(s) => s.update(field_name, msg, |s| ReflectValueBox::U32(*s)),
            Self::U64(s) => s.update(field_name, msg, |s| ReflectValueBox::U64(*s)),
            Self::I32(s) => s.update(field_name, msg, |s| ReflectValueBox::I32(*s)),
            Self::I64(s) => s.update(field_name, msg, |s| ReflectValueBox::I64(*s)),
            Self::F32(s) => s.update(field_name, msg, |s| ReflectValueBox::F32(*s)),
            Self::F64(s) => s.update(field_name, msg, |s| ReflectValueBox::F64(*s)),
            Self::Bool(s) => s.update(field_name, msg, |s| ReflectValueBox::Bool(*s)),
            Self::String(s) => s.update(field_name, msg, |s| ReflectValueBox::String(s.clone())),
            Self::VecU8(s) => s.update(field_name, msg, |s| ReflectValueBox::Bytes(s.clone())),
            Self::Enum(s) => s.update(field_name, msg),
            Self::Message(s) => s.update(field_name, msg),
        }
    }

    fn parse_from_msg(&mut self, field: &FieldDescriptor, msg: &dyn protobuf::MessageDyn) {
        match self {
            Self::U32(i) => i.parse_from_msg(field, msg),
            Self::U64(i) => i.parse_from_msg(field, msg),
            Self::I32(i) => i.parse_from_msg(field, msg),
            Self::I64(i) => i.parse_from_msg(field, msg),
            Self::F32(i) => i.parse_from_msg(field, msg),
            Self::F64(i) => i.parse_from_msg(field, msg),
            Self::Bool(i) => i.parse_from_msg(field, msg),
            Self::String(i) => i.parse_from_msg(field, msg),
            Self::VecU8(i) => i.parse_from_msg(field, msg),
            Self::Enum(i) => i.parse_from_msg(field, msg),
            Self::Message(i) => i.parse_from_msg(field, msg),
        }
    }
}

impl BuiltinTy<(), Repeated> {
    fn new_repeated(ty: RuntimeType, _field: &FieldDescriptor) -> Self {
        match ty {
            RuntimeType::Message(m) => BuiltinTy::Message(ParsedUserMessage::new_repeated(&m)),
            RuntimeType::I32 => BuiltinTy::I32(TyValue::new(())),
            RuntimeType::I64 => BuiltinTy::I64(TyValue::new(())),
            RuntimeType::U32 => BuiltinTy::U32(TyValue::new(())),
            RuntimeType::U64 => BuiltinTy::U64(TyValue::new(())),
            RuntimeType::F32 => BuiltinTy::F32(TyValue::new(())),
            RuntimeType::F64 => BuiltinTy::F64(TyValue::new(())),
            RuntimeType::Bool => BuiltinTy::Bool(TyValue::new(())),
            RuntimeType::Enum(d) => BuiltinTy::Enum(ParsedUserEnum::new(&d, None)),
            RuntimeType::String => BuiltinTy::String(TyValue::new(())),
            RuntimeType::VecU8 => BuiltinTy::VecU8(TyValue::new(())),
        }
    }
}

struct UserEnum {
    name: String,
    variants: Vec<(String, i32)>,
    default: Option<String>,
    desc: EnumDescriptor,
}

impl UserEnum {
    fn new(desc: &EnumDescriptor, default: Option<i32>) -> Self {
        let name = desc.full_name().to_owned();
        let variants = desc
            .values()
            .map(|variant| (variant.name().to_owned(), variant.value()))
            .collect::<Vec<_>>();

        let default = default.map(|value| {
            let variant = desc.values().find(|desc| desc.value() == value).unwrap();
            variant.name().to_owned()
        });

        Self {
            name,
            variants,
            default,
            desc: desc.clone(),
        }
    }

    fn display(
        &mut self,
        show: bool,
        first: bool,
        chosen: &mut i32,
        readonly: bool,
        ui: &mut egui::Ui,
    ) {
        if first {
            ui.label(&self.name);
        }
        if show {
            if !readonly {
                if let Some(default) = &self.default {
                    ui.label(format!("default: {default}"));
                }

                ui.menu_button("variants", |ui| {
                    for (name, value) in &self.variants {
                        if ui.button(name).clicked() {
                            *chosen = *value
                        }
                    }
                });
            }

            if let Some((name, _)) = self.variants.iter().find(|(_, num)| num == chosen) {
                let short_name = self.name.split('.').next_back().unwrap_or(&self.name);
                ui.label(format!("{}::{}", short_name, &name));
            }
        }
    }
}

pub struct ParsedUserEnum<V: TyStorage> {
    parsed: UserEnum,
    value: V::Stored<(i32, ())>,
}

impl<V: TyStorage> ParsedUserEnum<V>
where
    V::Stored<(i32, ())>: Default,
{
    fn new(desc: &EnumDescriptor, default: Option<i32>) -> Self {
        Self {
            parsed: UserEnum::new(desc, default),
            value: Default::default(),
        }
    }
}

impl<V: TyStorage> ParsedUserEnum<V> {
    fn display(&mut self, show: bool, first: bool, readonly: bool, ui: &mut egui::Ui) {
        let enums = V::foreach_mut(&mut self.value);
        for (val, _) in enums {
            self.parsed.display(show, first, val, readonly, ui);
        }
    }

    fn update(&mut self, field_name: &FieldDescriptor, msg: &mut dyn protobuf::MessageDyn) {
        V::update(field_name, msg, &mut self.value, |val, _| {
            protobuf::reflect::ReflectValueBox::Enum(self.parsed.desc.clone(), *val)
        })
    }

    fn parse_from_msg(&mut self, field: &FieldDescriptor, msg: &dyn protobuf::MessageDyn) {
        let storage = V::storage_from_field(field, msg);

        V::foreach_in_storage(&mut self.value, storage, |val| {
            let ReflectValueRef::Enum(_desc, i) = val else {
                return None;
            };
            Some((i, ()))
        })
    }
}

pub struct ParsedUserOneof {
    variants: Vec<ParsedField>,
    shown_field: Option<i32>,
}

impl ParsedUserOneof {
    fn new(oneof: &OneofDescriptor) -> Self {
        let variants = oneof
            .fields()
            .map(|field| ParsedField::new(&field))
            .collect::<Vec<_>>();

        Self {
            variants,
            shown_field: None,
        }
    }

    fn display(&mut self, readonly: bool, ui: &mut egui::Ui) {
        ui.vertical(|ui| {
            for variant in &mut self.variants {
                let show = match self.shown_field {
                    Some(num) => num == variant.field_num,
                    _ => false,
                };

                ui.horizontal(|ui| {
                    if !readonly && ui.add(egui::RadioButton::new(show, "")).clicked() {
                        self.shown_field = Some(variant.field_num);
                    }
                    variant.display(show, readonly, ui);
                });
            }
        });
    }

    fn update(&mut self, msg: &mut dyn protobuf::MessageDyn) {
        if let Some(variant) = self
            .variants
            .iter_mut()
            .find(|variant| match self.shown_field {
                Some(f) => f == variant.field_num,
                _ => false,
            })
        {
            variant.update(msg);
        }
    }
}

pub struct ParsedField {
    name: String,
    field_num: i32,
    ty: ParsedTy,
    desc: Option<FieldDescriptor>,
}

impl ParsedField {
    fn new(field: &FieldDescriptor) -> Self {
        let name = field.name().to_owned();

        Self {
            name,
            ty: ParsedTy::new(field),
            field_num: field.number(),
            desc: Some(field.clone()),
        }
    }

    fn display(&mut self, show: bool, readonly: bool, ui: &mut egui::Ui) {
        ui.label(&self.name);
        self.ty.display(show, readonly, ui);
    }

    fn update(&mut self, msg: &mut dyn protobuf::MessageDyn) {
        self.ty.update(self.desc.as_ref(), msg)
    }

    fn parse_from_msg(&mut self, f: &FieldDescriptor, msg: &dyn protobuf::MessageDyn) {
        self.ty.parse_from_msg(f, msg)
    }
}

pub struct ParsedUserMessage<V: TyStorage> {
    name: String,
    desc: MessageDescriptor,
    fields: V::Stored<(Vec<ParsedField>, Box<dyn protobuf::MessageDyn>)>,
}

impl<V: TyStorage> ParsedUserMessage<V> {
    fn parts(desc: &MessageDescriptor) -> (String, MessageDescriptor, Vec<ParsedField>) {
        let msg_name = desc.full_name().to_owned();

        let oneofs = desc
            .oneofs()
            .filter(|oneof| !oneof.is_synthetic())
            .collect::<Vec<_>>();
        let fields = desc.fields().filter(|field| {
            !oneofs.iter().any(|oneof| {
                oneof
                    .fields()
                    .any(|oneof_field| oneof_field.number() == field.number())
            })
        });

        let fields = fields.map(|field| ParsedField::new(&field));

        let oneofs = oneofs.iter().map(|oneof| ParsedField {
            name: oneof.name().to_owned(),
            ty: ParsedTy::Oneof(ParsedUserOneof::new(oneof)),
            field_num: -1,
            desc: None,
        });

        let fields = fields.chain(oneofs).collect::<Vec<_>>();

        (msg_name, desc.clone(), fields)
    }

    fn display(&mut self, show: bool, first: bool, readonly: bool, ui: &mut egui::Ui) {
        ui.vertical(|ui| {
            if first {
                ui.label(&self.name);
            }

            if show {
                <V as TyStorage>::display(&mut self.fields, readonly, ui);
            }
        });
    }

    fn update(&mut self, field_name: &FieldDescriptor, msg: &mut dyn protobuf::MessageDyn) {
        V::update(field_name, msg, &mut self.fields, |fields, sub_msg| {
            for field in fields {
                let m = &mut **sub_msg;
                field.update(m)
            }
            sub_msg.clone().into()
        })
    }

    fn parse_from_msg(&mut self, field: &FieldDescriptor, msg: &dyn protobuf::MessageDyn) {
        let storage = V::storage_from_field(field, msg);

        V::foreach_in_storage(&mut self.fields, storage, |val| {
            let ReflectValueRef::Message(msg) = val else {
                return None;
            };

            let msg = msg.clone_box();
            let msg_desc = msg.descriptor_dyn();

            let (_, _, mut fields) = Self::parts(&self.desc);

            for field in &mut fields {
                if let Some(field_desc) = msg_desc.field_by_number(field.field_num as _) {
                    field.parse_from_msg(&field_desc, &*msg);
                } else {
                    for oneof in msg_desc.oneofs() {
                        if let Some(msg_variant) =
                            oneof.fields().find(|v| v.get_singular(&*msg).is_some())
                            && let Some(self_variant) = {
                                if let ParsedTy::Oneof(f) = &mut field.ty {
                                    f.variants
                                        .iter_mut()
                                        .find(|v| v.field_num == msg_variant.number())
                                } else {
                                    None
                                }
                            }
                        {
                            self_variant.parse_from_msg(&msg_variant, &*msg)
                        }
                    }
                }
            }
            Some((fields, self.desc.new_instance()))
        });
    }
}

impl ParsedUserMessage<Literal> {
    fn new_singular(desc: &MessageDescriptor) -> Self {
        let (name, d, fields) = Self::parts(desc);
        Self {
            name,
            desc: d,
            fields: (fields, desc.new_instance()),
        }
    }

    fn update_root(&mut self) -> &dyn protobuf::MessageDyn {
        let m = &mut *self.fields.1;
        for field in &mut self.fields.0 {
            field.update(m)
        }
        m
    }

    fn parse_from_root_msg(&mut self, msg: &MessageDescriptor, msg2: &dyn protobuf::MessageDyn) {
        for field in &mut self.fields.0 {
            if let Some(f) = msg.field_by_number(field.field_num as _) {
                field.parse_from_msg(&f, msg2);
            } else if let ParsedTy::Oneof(self_oneof) = &mut field.ty {
                for oneof in msg.oneofs() {
                    if let Some(msg_variant) =
                        oneof.fields().find(|v| v.get_singular(msg2).is_some())
                    {
                        if let Some(field) = match self_oneof
                            .variants
                            .iter_mut()
                            .find(|v| v.field_num == msg_variant.number())
                        {
                            Some(res) => {
                                self_oneof.shown_field = Some(res.field_num);
                                Some(res)
                            }
                            None => {
                                self_oneof.shown_field = None;
                                None
                            }
                        } {
                            field.parse_from_msg(&msg_variant, msg2)
                        }
                    } else {
                        self_oneof.shown_field = None;
                    }
                }
            }
        }
    }
}

impl ParsedUserMessage<Repeated> {
    fn new_repeated(desc: &MessageDescriptor) -> Self {
        let (name, d, fields) = Self::parts(desc);
        Self {
            name,
            desc: d,
            fields: vec![(fields, desc.new_instance())],
        }
    }
}

pub enum Parsed {
    Message(ParsedUserMessage<Literal>),
    Enum(ParsedUserEnum<Literal>),
}

impl Parsed {
    fn display<'a>(
        &mut self,
        show: bool,
        buf: &'a mut Vec<u8>,
        readonly: bool,
        ui: &mut egui::Ui,
    ) -> Option<&'a [u8]> {
        ui.vertical(|ui| {
            match self {
                Self::Message(m) => {
                    m.display(show, true, readonly, ui);

                    if show && !readonly {
                        let msg = m.update_root();

                        buf.clear();
                        if msg.write_to_vec_dyn(buf).is_ok() {
                            Some(buf)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
                Self::Enum(e) => {
                    //TODO: support for showing enums as an encoded output stream
                    e.display(show, true, readonly, ui);
                    None
                }
            }
        })
        .inner
        .map(|b| &**b)
    }
}
